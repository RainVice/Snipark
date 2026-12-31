use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui::{
    AnimationExt, AnyElement, Context, Focusable, Hsla, MouseButton, SpringAnimation, Window, div,
    prelude::*, px, rgb,
};
use snipark_application::{APP_VERSION, GITHUB_RELEASES_WEB_URL};
use snipark_capture::{OcrModelInstallState, format_bytes_human};
use snipark_domain::{
    CaptureSaveFormat, GIF_FPS_OPTIONS, GIF_MAX_EDGE_OPTIONS, GIF_MAX_MB_OPTIONS,
    GIF_MAX_SECS_OPTIONS, GlassEngine, GlassSettings, LanguageSetting, MP4_FPS_OPTIONS,
    MP4_MAX_SECS_OPTIONS, Mp4Quality, OcrEngineChoice, PanelPlacementMode, PreviewDisplayMode,
    RecordingFormat, RecordingScale, ResolvedLocale, ThemeMode,
};
use snipark_i18n::{TextKey, t, t_args};
use snipark_platform::{
    has_accessibility_permission, has_screen_recording_permission, is_macos, is_windows,
    open_accessibility_settings, open_external_url, open_path_in_os,
    open_screen_recording_settings, request_accessibility_permission,
    request_screen_recording_permission, reveal_in_file_manager, uses_custom_glass_backdrop,
};

use crate::shared::icons::{Icon, icon};
use crate::shared::liquid_glass::{SPRING_GLASS_PRESS, spring_for_motion};
use crate::shared::theme::{RADIUS_CHIP, RADIUS_MENU_ITEM};
use crate::shared::ui_kit::{BannerTone, SolidButtonTone, solid_button, subtle_button};

use super::controls::{
    SegmentChoice, SettingsVisualStyle, SliderRowSpec, card_body_row, card_control_row,
    card_notice_row, form_field_row, glass_param_row, radio_card_row, section_label,
    segmented_control, setting_card, toggle_card_row,
};
use super::{SettingsWindowView, UpdateUiState};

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
            glass_rows.push(card_notice_row(
                t(locale, TextKey::SettingGlassMacNativeNote),
                theme.text_tertiary,
                None,
            ));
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

        col = col
            .child(section_label(
                theme,
                t(locale, TextKey::SettingUpdateSectionTitle),
            ))
            .child(self.render_update_card(style, locale, settings.translation.offline_only, cx));

        col.into_any_element()
    }

    fn render_update_card(
        &self,
        style: &SettingsVisualStyle,
        locale: ResolvedLocale,
        offline_only: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = style.theme;
        let state = self.update_state.clone();
        let is_busy = matches!(
            state,
            UpdateUiState::Checking | UpdateUiState::Downloading { .. }
        );
        let view_check = cx.entity();
        let view_open_url = cx.entity();

        let release_page_url = match &state {
            UpdateUiState::Available(r)
            | UpdateUiState::Downloading { release: r, .. }
            | UpdateUiState::Ready { release: r, .. } => r.html_url.clone(),
            UpdateUiState::Error {
                release: Some(r), ..
            } => r.html_url.clone(),
            _ => GITHUB_RELEASES_WEB_URL.to_string(),
        };

        let top_row = card_body_row()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.text_primary)
                            .child(t(locale, TextKey::SettingUpdateCurrentVersion)),
                    )
                    .child(
                        div()
                            .font_family("monospace")
                            .text_size(px(11.5))
                            .text_color(theme.text_secondary)
                            .child(format!("Snipark v{APP_VERSION}")),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.0))
                    .child(subtle_button(
                        "btn-open-github-releases",
                        t(locale, TextKey::SettingUpdateOpenReleaseBtn),
                        true,
                        Some(Icon::ExternalLink),
                        Some(theme.divider),
                        theme,
                        move |_, cx| {
                            let url = release_page_url.clone();
                            if let Err(err) = open_external_url(&url) {
                                view_open_url.update(cx, |this, cx| {
                                    this.set_status_banner(
                                        t_args(
                                            locale,
                                            TextKey::ErrActionFailed,
                                            &[("error", &err)],
                                        ),
                                        BannerTone::Error,
                                        cx,
                                    );
                                });
                            }
                        },
                    ))
                    .child(solid_button(
                        "btn-check-updates",
                        t(
                            locale,
                            if matches!(state, UpdateUiState::Checking) {
                                TextKey::SettingUpdateChecking
                            } else {
                                TextKey::SettingUpdateCheckBtn
                            },
                        ),
                        SolidButtonTone::Primary,
                        !offline_only && !is_busy,
                        Some(Icon::Refresh),
                        theme,
                        move |_, cx| {
                            view_check.update(cx, |this, cx| {
                                this.start_update_check(cx);
                            });
                        },
                    )),
            )
            .into_any_element();

        let mut rows: Vec<AnyElement> = vec![top_row];

        if offline_only {
            rows.push(card_notice_row(
                t(locale, TextKey::SettingUpdateOfflineNotice),
                theme.text_tertiary,
                None,
            ));
        }

        match state {
            UpdateUiState::Idle | UpdateUiState::Checking => {}
            UpdateUiState::UpToDate { latest } => {
                rows.push(
                    card_body_row()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .text_size(px(12.0))
                        .text_color(theme.success)
                        .child(icon(Icon::Check, 13.0, theme.success))
                        .child(div().flex_1().min_w_0().child(t_args(
                            locale,
                            TextKey::SettingUpdateUpToDate,
                            &[("version", &latest)],
                        )))
                        .into_any_element(),
                );
            }
            UpdateUiState::Available(release) => {
                let view_dl = cx.entity();
                let rel_dl = release.clone();
                let has_asset = release.asset.is_some();
                let asset_size = release
                    .asset
                    .as_ref()
                    .map(|a| format_bytes_human(a.byte_size));

                let mut box_el = card_body_row().flex().flex_col().gap(px(8.0)).child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .text_size(px(12.5))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.accent)
                                .child(icon(Icon::Download, 13.0, theme.accent))
                                .child(div().min_w_0().child(t_args(
                                    locale,
                                    TextKey::SettingUpdateAvailableTitle,
                                    &[("version", &release.version)],
                                ))),
                        )
                        .when_some(asset_size, |el, sz| {
                            el.child(
                                div()
                                    .flex_shrink_0()
                                    .font_family("monospace")
                                    .text_size(px(11.0))
                                    .text_color(theme.text_tertiary)
                                    .child(sz),
                            )
                        }),
                );

                if !release.notes_excerpt.is_empty() {
                    box_el = box_el.child(
                        div()
                            .w_full()
                            .min_w_0()
                            .px(px(10.0))
                            .py(px(8.0))
                            .rounded(px(RADIUS_CHIP))
                            .bg(theme.input_bg)
                            .text_size(px(11.5))
                            .line_height(px(16.5))
                            .text_color(theme.text_secondary)
                            .child(release.notes_excerpt.clone()),
                    );
                }

                if has_asset {
                    box_el =
                        box_el.child(div().flex().items_center().gap(px(8.0)).child(solid_button(
                            "btn-download-update",
                            t(locale, TextKey::SettingUpdateDownloadBtn),
                            SolidButtonTone::Primary,
                            !offline_only,
                            Some(Icon::Download),
                            theme,
                            move |_, cx| {
                                let r = rel_dl.clone();
                                view_dl.update(cx, |this, cx| {
                                    this.start_update_download(r, cx);
                                });
                            },
                        )));
                } else {
                    box_el = box_el.child(
                        div()
                            .text_size(px(11.5))
                            .line_height(px(16.5))
                            .text_color(theme.text_tertiary)
                            .child(t(locale, TextKey::SettingUpdateNoAsset)),
                    );
                }

                box_el = box_el.child(
                    div()
                        .text_size(px(11.0))
                        .line_height(px(15.5))
                        .text_color(theme.text_tertiary)
                        .child(t(locale, TextKey::SettingUpdateDowngradeNote)),
                );

                rows.push(box_el.into_any_element());
            }
            UpdateUiState::Downloading {
                downloaded, total, ..
            } => {
                let view_cancel = cx.entity();
                let ratio = if total > 0 {
                    (downloaded as f32 / total as f32).clamp(0.02, 1.0)
                } else {
                    0.15
                };
                let done_str = format_bytes_human(downloaded);
                let total_str = if total > 0 {
                    format_bytes_human(total)
                } else {
                    "—".into()
                };
                rows.push(
                    card_body_row()
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .min_w_0()
                                        .text_size(px(12.0))
                                        .text_color(theme.text_primary)
                                        .child(t_args(
                                            locale,
                                            TextKey::SettingUpdateDownloading,
                                            &[("done", &done_str), ("total", &total_str)],
                                        )),
                                )
                                .child(subtle_button(
                                    "btn-cancel-update-download",
                                    t(locale, TextKey::SettingUpdateCancelBtn),
                                    true,
                                    Some(Icon::Close),
                                    Some(theme.divider),
                                    theme,
                                    move |_, cx| {
                                        view_cancel.update(cx, |this, cx| {
                                            this.cancel_update_download(cx);
                                        });
                                    },
                                )),
                        )
                        .child(
                            div()
                                .w_full()
                                .h(px(6.0))
                                .rounded_full()
                                .bg(theme.chip_bg)
                                .overflow_hidden()
                                .child(
                                    div()
                                        .h_full()
                                        .w(gpui::relative(ratio))
                                        .rounded_full()
                                        .bg(theme.accent),
                                ),
                        )
                        .into_any_element(),
                );
            }
            UpdateUiState::Ready { file, .. } => {
                let sha_short: String = file.sha256_hex.chars().take(12).collect();
                let open_path = file.file_path.clone();
                let reveal_path = file.file_path.clone();
                let view_inst = cx.entity();
                let view_rev = cx.entity();

                rows.push(
                    card_body_row()
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .text_size(px(12.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.success)
                                .child(icon(Icon::Check, 13.0, theme.success))
                                .child(div().flex_1().min_w_0().child(t_args(
                                    locale,
                                    TextKey::SettingUpdateReadyTitle,
                                    &[("sha", &sha_short)],
                                ))),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(8.0))
                                .child(solid_button(
                                    "btn-open-update-installer",
                                    t(locale, TextKey::SettingUpdateInstallBtn),
                                    SolidButtonTone::Primary,
                                    true,
                                    Some(Icon::Download),
                                    theme,
                                    move |_, cx| {
                                        if let Err(err) = open_path_in_os(&open_path) {
                                            view_inst.update(cx, |this, cx| {
                                                this.set_status_banner(
                                                    t_args(
                                                        locale,
                                                        TextKey::ErrActionFailed,
                                                        &[("error", &err)],
                                                    ),
                                                    BannerTone::Error,
                                                    cx,
                                                );
                                            });
                                        }
                                    },
                                ))
                                .child(subtle_button(
                                    "btn-reveal-update-installer",
                                    t(locale, TextKey::SettingUpdateRevealBtn),
                                    true,
                                    Some(Icon::FolderOpen),
                                    Some(theme.divider),
                                    theme,
                                    move |_, cx| {
                                        if let Err(err) = reveal_in_file_manager(&reveal_path) {
                                            view_rev.update(cx, |this, cx| {
                                                this.set_status_banner(
                                                    t_args(
                                                        locale,
                                                        TextKey::ErrActionFailed,
                                                        &[("error", &err)],
                                                    ),
                                                    BannerTone::Error,
                                                    cx,
                                                );
                                            });
                                        }
                                    },
                                )),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .line_height(px(15.5))
                                .text_color(theme.text_tertiary)
                                .child(t(locale, TextKey::SettingUpdateDowngradeNote)),
                        )
                        .into_any_element(),
                );
            }
            UpdateUiState::Error { message, release } => {
                let view_retry = cx.entity();
                rows.push(
                    card_body_row()
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .flex()
                                .items_start()
                                .gap(px(6.0))
                                .text_size(px(11.5))
                                .line_height(px(16.5))
                                .text_color(theme.danger)
                                .child(div().flex_shrink_0().pt(px(2.0)).child(icon(
                                    Icon::AlertTriangle,
                                    13.0,
                                    theme.danger,
                                )))
                                .child(div().flex_1().min_w_0().child(message)),
                        )
                        .when_some(release, |el, rel| {
                            el.child(div().flex().items_center().child(subtle_button(
                                "btn-retry-update-download",
                                t(locale, TextKey::SettingUpdateDownloadBtn),
                                !offline_only,
                                Some(Icon::Refresh),
                                Some(theme.divider),
                                theme,
                                move |_, cx| {
                                    let r = rel.clone();
                                    view_retry.update(cx, |this, cx| {
                                        this.start_update_download(r, cx);
                                    });
                                },
                            )))
                        })
                        .into_any_element(),
                );
            }
        }

        setting_card(style, rows)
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
            // Card 3: Local OCR (System Native default + optional downloadable PP-OCRv6 ONNX models)
            .child(section_label(
                theme,
                t(locale, TextKey::SettingOcrEngineTitle),
            ))
            .child(self.render_ocr_engine_card(style, locale, cx))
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
                    .child(t(locale, TextKey::SettingOcrModelPrivacyNote)),
            )
            // Card 4: Screen Recording (MP4 / GIF) defaults & limits
            .child(section_label(
                theme,
                t(locale, TextKey::SettingRecordSection),
            ))
            .child(self.render_recording_settings_card(style, locale, cx))
            .child(
                div()
                    .px(px(6.0))
                    .text_size(px(12.0))
                    .line_height(px(17.0))
                    .text_color(theme.text_secondary)
                    .child(t(locale, TextKey::SettingRecordPrivacyNote)),
            );

        col.into_any_element()
    }

    fn start_ocr_model_download(&mut self, choice: OcrEngineChoice, cx: &mut Context<Self>) {
        let Some(manager) = self.config.read(cx).ocr_model_manager.clone() else {
            return;
        };
        if matches!(
            self.model_download_state.get(&choice),
            Some(OcrModelInstallState::Downloading { .. })
        ) {
            return;
        }
        let total = snipark_capture::pack_for_engine(choice)
            .map(|p| p.total_bytes)
            .unwrap_or(0);
        let next_epoch = self
            .model_download_epoch
            .get(&choice)
            .copied()
            .unwrap_or(0)
            .wrapping_add(1);
        self.model_download_epoch.insert(choice, next_epoch);
        let cancel = Arc::new(AtomicBool::new(false));
        self.model_download_cancel.insert(choice, cancel.clone());
        self.model_download_state.insert(
            choice,
            OcrModelInstallState::Downloading {
                downloaded_bytes: 0,
                total_bytes: total,
            },
        );
        cx.notify();

        let progress = Arc::new(std::sync::Mutex::new((0u64, total)));
        let prog_cb = progress.clone();
        let (done_tx, done_rx) = std::sync::mpsc::sync_channel::<Result<u64, String>>(1);
        std::thread::Builder::new()
            .name("snipark-ocr-dl".into())
            .spawn(move || {
                let res = manager.download(
                    choice,
                    cancel,
                    Arc::new(move |dl, tot| {
                        if let Ok(mut g) = prog_cb.lock() {
                            *g = (dl, tot);
                        }
                    }),
                );
                let _ = done_tx.send(res);
            })
            .ok();

        let view_weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;
                match done_rx.try_recv() {
                    Ok(Ok(bytes)) => {
                        let _ = view_weak.update(cx, |this, cx| {
                            if this.model_download_epoch.get(&choice).copied() != Some(next_epoch) {
                                return;
                            }
                            this.model_download_cancel.remove(&choice);
                            this.model_download_state
                                .insert(choice, OcrModelInstallState::Installed { bytes });
                            this.config.update(cx, |cfg, cx| {
                                cfg.update_setting(|s| s.capture.ocr_engine = choice, false, cx);
                            });
                            cx.notify();
                        });
                        break;
                    }
                    Ok(Err(err)) => {
                        let _ = view_weak.update(cx, |this, cx| {
                            if this.model_download_epoch.get(&choice).copied() != Some(next_epoch) {
                                return;
                            }
                            this.model_download_cancel.remove(&choice);
                            if err == "cancelled" {
                                this.model_download_state.remove(&choice);
                            } else {
                                this.model_download_state
                                    .insert(choice, OcrModelInstallState::Failed(err));
                            }
                            cx.notify();
                        });
                        break;
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        let (dl, tot) = progress.lock().map(|g| *g).unwrap_or((0, total));
                        let still_active = view_weak
                            .update(cx, |this, cx| {
                                if this.model_download_epoch.get(&choice).copied()
                                    != Some(next_epoch)
                                {
                                    return false;
                                }
                                this.model_download_state.insert(
                                    choice,
                                    OcrModelInstallState::Downloading {
                                        downloaded_bytes: dl,
                                        total_bytes: tot,
                                    },
                                );
                                cx.notify();
                                true
                            })
                            .unwrap_or(false);
                        if !still_active {
                            break;
                        }
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        let _ = view_weak.update(cx, |this, cx| {
                            if this.model_download_epoch.get(&choice).copied() != Some(next_epoch) {
                                return;
                            }
                            this.model_download_cancel.remove(&choice);
                            this.model_download_state.remove(&choice);
                            cx.notify();
                        });
                        break;
                    }
                }
            }
        })
        .detach();
    }

    fn render_ocr_engine_card(
        &self,
        style: &SettingsVisualStyle,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = style.theme;
        let selected_engine = self.config.read(cx).settings.capture.ocr_engine;
        let manager = self.config.read(cx).ocr_model_manager.clone();
        let specs = [
            (
                OcrEngineChoice::System,
                TextKey::SettingOcrEngineSystem,
                TextKey::SettingOcrEngineSystemDesc,
                "ocr-eng-system",
                "ocr-dl-system",
                "ocr-cancel-system",
                "ocr-retry-system",
                "ocr-rm-system",
            ),
            (
                OcrEngineChoice::PpOcrV6Tiny,
                TextKey::SettingOcrEnginePpTiny,
                TextKey::SettingOcrEnginePpTinyDesc,
                "ocr-eng-tiny",
                "ocr-dl-tiny",
                "ocr-cancel-tiny",
                "ocr-retry-tiny",
                "ocr-rm-tiny",
            ),
            (
                OcrEngineChoice::PpOcrV6Small,
                TextKey::SettingOcrEnginePpSmall,
                TextKey::SettingOcrEnginePpSmallDesc,
                "ocr-eng-small",
                "ocr-dl-small",
                "ocr-cancel-small",
                "ocr-retry-small",
                "ocr-rm-small",
            ),
            (
                OcrEngineChoice::PpOcrV6Medium,
                TextKey::SettingOcrEnginePpMedium,
                TextKey::SettingOcrEnginePpMediumDesc,
                "ocr-eng-medium",
                "ocr-dl-medium",
                "ocr-cancel-medium",
                "ocr-retry-medium",
                "ocr-rm-medium",
            ),
        ];

        let mut rows: Vec<AnyElement> = Vec::with_capacity(specs.len());
        for (choice, title_key, desc_key, row_id, act_id, cancel_id, retry_id, rm_id) in specs {
            let install_state = if let Some(s) = self.model_download_state.get(&choice) {
                s.clone()
            } else if let Some(m) = manager.as_ref() {
                m.status(choice)
            } else {
                OcrModelInstallState::NotInstalled
            };
            let is_installed = !choice.is_downloadable()
                || matches!(install_state, OcrModelInstallState::Installed { .. });
            let is_selected = selected_engine == choice;

            let view_act = cx.entity();
            let view_rm = cx.entity();
            let cfg_sel = self.config.clone();
            let cfg_rm = self.config.clone();

            let trailing: Option<AnyElement> = if !choice.is_downloadable() {
                None
            } else {
                Some(match install_state {
                    OcrModelInstallState::NotInstalled => solid_button(
                        act_id,
                        t(locale, TextKey::SettingOcrModelDownloadBtn),
                        SolidButtonTone::Primary,
                        true,
                        Some(Icon::Download),
                        theme,
                        move |_, cx| {
                            view_act.update(cx, |this, cx| {
                                this.start_ocr_model_download(choice, cx);
                            });
                        },
                    ),
                    OcrModelInstallState::Downloading {
                        downloaded_bytes,
                        total_bytes,
                    } => {
                        let pct = downloaded_bytes
                            .saturating_mul(100)
                            .checked_div(total_bytes)
                            .unwrap_or(0)
                            .min(99);
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(theme.text_secondary)
                                    .child(t_args(
                                        locale,
                                        TextKey::SettingOcrModelDownloading,
                                        &[("pct", &pct.to_string())],
                                    )),
                            )
                            .child(subtle_button(
                                cancel_id,
                                t(locale, TextKey::SettingOcrModelCancelBtn),
                                true,
                                None,
                                Some(theme.divider),
                                theme,
                                move |_, cx| {
                                    view_act.update(cx, |this, cx| {
                                        if let Some(flag) =
                                            this.model_download_cancel.remove(&choice)
                                        {
                                            flag.store(true, Ordering::Release);
                                        }
                                        let next_ep = this
                                            .model_download_epoch
                                            .get(&choice)
                                            .copied()
                                            .unwrap_or(0)
                                            .wrapping_add(1);
                                        this.model_download_epoch.insert(choice, next_ep);
                                        this.model_download_state.remove(&choice);
                                        cx.notify();
                                    });
                                },
                            ))
                            .into_any_element()
                    }
                    OcrModelInstallState::Installed { bytes } => {
                        let mgr_rm = manager.clone();
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(div().text_size(px(11.0)).text_color(theme.success).child(
                                t_args(
                                    locale,
                                    TextKey::SettingOcrModelInstalled,
                                    &[("size", &format_bytes_human(bytes))],
                                ),
                            ))
                            .child(subtle_button(
                                rm_id,
                                t(locale, TextKey::SettingOcrModelDeleteBtn),
                                true,
                                Some(Icon::Trash),
                                Some(theme.divider),
                                theme,
                                move |_, cx| {
                                    if let Some(m) = mgr_rm.as_ref() {
                                        let _ = m.remove(choice);
                                    }
                                    cfg_rm.update(cx, |cfg, cx| {
                                        if cfg.settings.capture.ocr_engine == choice {
                                            cfg.update_setting(
                                                |s| s.capture.ocr_engine = OcrEngineChoice::System,
                                                false,
                                                cx,
                                            );
                                        }
                                    });
                                    view_rm.update(cx, |this, cx| {
                                        if let Some(flag) =
                                            this.model_download_cancel.remove(&choice)
                                        {
                                            flag.store(true, Ordering::Release);
                                        }
                                        let next_ep = this
                                            .model_download_epoch
                                            .get(&choice)
                                            .copied()
                                            .unwrap_or(0)
                                            .wrapping_add(1);
                                        this.model_download_epoch.insert(choice, next_ep);
                                        this.model_download_state.remove(&choice);
                                        cx.notify();
                                    });
                                },
                            ))
                            .into_any_element()
                    }
                    OcrModelInstallState::Failed(ref err) => div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .max_w(px(140.0))
                                .truncate()
                                .text_size(px(11.0))
                                .text_color(theme.danger)
                                .child(err.clone()),
                        )
                        .child(subtle_button(
                            retry_id,
                            t(locale, TextKey::SettingOcrModelRetryBtn),
                            true,
                            Some(Icon::Refresh),
                            Some(theme.divider),
                            theme,
                            move |_, cx| {
                                view_act.update(cx, |this, cx| {
                                    this.start_ocr_model_download(choice, cx);
                                });
                            },
                        ))
                        .into_any_element(),
                })
            };

            let row = div()
                .id(row_id)
                .mx(px(4.0))
                .my(px(2.0))
                .min_w_0()
                .min_h(px(48.0))
                .rounded(px(RADIUS_MENU_ITEM))
                .px(px(12.0))
                .py(px(10.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .when(is_installed, |el| {
                    el.cursor_pointer()
                        .hover(|s| s.bg(theme.row_hover_bg))
                        .on_click(move |_, _, cx| {
                            cfg_sel.update(cx, |cfg, cx| {
                                cfg.update_setting(|s| s.capture.ocr_engine = choice, false, cx);
                            });
                        })
                })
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
                                .w(px(16.0))
                                .h(px(16.0))
                                .rounded_full()
                                .border_1()
                                .border_color(if is_selected {
                                    theme.accent
                                } else {
                                    theme.border
                                })
                                .bg(if is_selected {
                                    theme.accent
                                } else {
                                    gpui::transparent_black()
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(is_selected, |el| {
                                    el.child(
                                        div()
                                            .w(px(6.0))
                                            .h(px(6.0))
                                            .rounded_full()
                                            .bg(rgb(0xFFFFFF)),
                                    )
                                }),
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
                                        .child(t(locale, title_key)),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .line_height(px(16.0))
                                        .text_color(theme.text_secondary)
                                        .child(t(locale, desc_key)),
                                ),
                        ),
                )
                .when_some(trailing, |el, tr| el.child(div().flex_shrink_0().child(tr)));
            rows.push(row.into_any_element());
        }

        setting_card(style, rows)
    }

    fn render_recording_settings_card(
        &self,
        style: &SettingsVisualStyle,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = style.theme;
        let rec = self.config.read(cx).settings.capture.record.clone();
        let cfg_fmt = self.config.clone();
        let cfg_g_fps = self.config.clone();
        let cfg_g_scale = self.config.clone();
        let cfg_g_edge = self.config.clone();
        let cfg_g_sec = self.config.clone();
        let cfg_g_mb = self.config.clone();
        let cfg_m_fps = self.config.clone();
        let cfg_m_scale = self.config.clone();
        let cfg_m_q = self.config.clone();
        let cfg_m_sec = self.config.clone();
        let cfg_cur = self.config.clone();
        let cfg_rip = self.config.clone();
        let cfg_cd = self.config.clone();
        let cfg_mic = self.config.clone();
        let cfg_sys = self.config.clone();

        let format_row = card_control_row(
            theme,
            t(locale, TextKey::SettingRecordDefaultFormat),
            segmented_control(
                "rec-default-fmt",
                style,
                [
                    (RecordingFormat::Mp4, TextKey::RecordFormatMp4),
                    (RecordingFormat::Gif, TextKey::RecordFormatGif),
                ]
                .into_iter()
                .map(|(fmt, lbl_key)| {
                    let cfg_c = cfg_fmt.clone();
                    SegmentChoice {
                        id: format!("rec-fmt-{fmt:?}"),
                        label: t(locale, lbl_key).to_string(),
                        active: rec.format == fmt,
                        on_select: Rc::new(move |cx| {
                            cfg_c.update(cx, |cfg, cx| {
                                cfg.update_setting(|s| s.capture.record.format = fmt, false, cx);
                            });
                        }),
                    }
                })
                .collect(),
                cx,
            ),
        );

        let scale_label = |sc: RecordingScale| match sc {
            RecordingScale::Half => t(locale, TextKey::RecordScaleHalf),
            RecordingScale::Logical => t(locale, TextKey::RecordScaleLogical),
            RecordingScale::Native => t(locale, TextKey::RecordScaleNative),
        };
        let dur_label = |secs: u32| {
            if secs == 0 {
                t(locale, TextKey::RecordDurationUnlimited).to_string()
            } else if secs >= 60 && secs.is_multiple_of(60) {
                format!("{}m", secs / 60)
            } else {
                format!("{secs}s")
            }
        };

        let dropdown_anchors = self.dropdown_anchors.clone();
        let open_dd_id = self.open_dropdown.as_ref().map(|d| d.id);
        let view_dd = cx.entity();
        let dropdown_row = |id: &'static str,
                            title: &'static str,
                            value: String,
                            options: Vec<super::DropdownOption>| {
            let anchors_measure = dropdown_anchors.clone();
            let is_open = open_dd_id == Some(id);
            let view_toggle = view_dd.clone();
            let trigger = div()
                .id(id)
                .relative()
                .min_w(px(124.0))
                .h(px(30.0))
                .px(px(10.0))
                .rounded(px(8.0))
                .bg(if is_open {
                    theme.accent_soft
                } else {
                    theme.chip_bg
                })
                .border_1()
                .border_color(if is_open { theme.accent } else { theme.divider })
                .hover(|s| s.bg(theme.row_hover_bg))
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .text_size(px(12.0))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(theme.text_primary)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    let opts = options
                        .iter()
                        .map(|o| super::DropdownOption {
                            id: o.id.clone(),
                            label: o.label.clone(),
                            selected: o.selected,
                            on_select: o.on_select.clone(),
                        })
                        .collect();
                    view_toggle.update(cx, |this, cx| {
                        if this.open_dropdown.as_ref().is_some_and(|d| d.id == id) {
                            this.open_dropdown = None;
                        } else {
                            this.open_dropdown =
                                Some(super::OpenSettingsDropdown { id, options: opts });
                        }
                        cx.notify();
                    });
                })
                .child(
                    gpui::canvas(
                        |_, _, _| (),
                        move |bounds, _, _, _| {
                            anchors_measure.borrow_mut().insert(
                                id,
                                snipark_domain::Rect::new(
                                    bounds.origin.x.as_f32(),
                                    bounds.origin.y.as_f32(),
                                    bounds.size.width.as_f32(),
                                    bounds.size.height.as_f32(),
                                ),
                            );
                        },
                    )
                    .absolute()
                    .inset_0(),
                )
                .child(div().whitespace_nowrap().child(value))
                .child(icon(
                    if is_open {
                        Icon::ChevronUp
                    } else {
                        Icon::ChevronDown
                    },
                    12.0,
                    theme.text_secondary,
                ));
            card_control_row(theme, title, trigger.into_any_element())
        };

        let gif_edge_str = if rec.gif_max_edge == 0 {
            t(locale, TextKey::RecordDurationUnlimited).to_string()
        } else {
            t_args(
                locale,
                TextKey::RecordMaxEdgeChip,
                &[("px", &rec.gif_max_edge.to_string())],
            )
        };
        let gif_mb_str = if rec.gif_max_mb == 0 {
            t(locale, TextKey::RecordDurationUnlimited).to_string()
        } else {
            format!("{} MB", rec.gif_max_mb)
        };
        let mp4_q_str = match rec.mp4_quality {
            Mp4Quality::Low => t(locale, TextKey::RecordQualityLow).to_string(),
            Mp4Quality::Standard => t(locale, TextKey::RecordQualityStandard).to_string(),
            Mp4Quality::High => t(locale, TextKey::RecordQualityHigh).to_string(),
        };

        let scale_choices = [
            RecordingScale::Half,
            RecordingScale::Logical,
            RecordingScale::Native,
        ];

        let gif_fps_opts = GIF_FPS_OPTIONS
            .into_iter()
            .map(|fps| {
                let c = cfg_g_fps.clone();
                super::DropdownOption {
                    id: format!("opt-gif-fps-{fps}"),
                    label: t_args(locale, TextKey::RecordFpsChip, &[("fps", &fps.to_string())]),
                    selected: rec.gif_fps == fps,
                    on_select: Rc::new(move |cx| {
                        c.update(cx, |cfg, cx| {
                            cfg.update_setting(|s| s.capture.record.gif_fps = fps, false, cx);
                        });
                    }),
                }
            })
            .collect();

        let gif_scale_opts = scale_choices
            .into_iter()
            .map(|sc| {
                let c = cfg_g_scale.clone();
                super::DropdownOption {
                    id: format!("opt-gif-scale-{sc:?}"),
                    label: scale_label(sc).to_string(),
                    selected: rec.gif_scale == sc,
                    on_select: Rc::new(move |cx| {
                        c.update(cx, |cfg, cx| {
                            cfg.update_setting(|s| s.capture.record.gif_scale = sc, false, cx);
                        });
                    }),
                }
            })
            .collect();

        let gif_edge_opts = GIF_MAX_EDGE_OPTIONS
            .into_iter()
            .map(|edge| {
                let c = cfg_g_edge.clone();
                let label = if edge == 0 {
                    t(locale, TextKey::RecordDurationUnlimited).to_string()
                } else {
                    t_args(
                        locale,
                        TextKey::RecordMaxEdgeChip,
                        &[("px", &edge.to_string())],
                    )
                };
                super::DropdownOption {
                    id: format!("opt-gif-edge-{edge}"),
                    label,
                    selected: rec.gif_max_edge == edge,
                    on_select: Rc::new(move |cx| {
                        c.update(cx, |cfg, cx| {
                            cfg.update_setting(|s| s.capture.record.gif_max_edge = edge, false, cx);
                        });
                    }),
                }
            })
            .collect();

        let gif_secs_opts = GIF_MAX_SECS_OPTIONS
            .into_iter()
            .map(|secs| {
                let c = cfg_g_sec.clone();
                super::DropdownOption {
                    id: format!("opt-gif-secs-{secs}"),
                    label: dur_label(secs),
                    selected: rec.gif_max_secs == secs,
                    on_select: Rc::new(move |cx| {
                        c.update(cx, |cfg, cx| {
                            cfg.update_setting(|s| s.capture.record.gif_max_secs = secs, false, cx);
                        });
                    }),
                }
            })
            .collect();

        let gif_mb_opts = GIF_MAX_MB_OPTIONS
            .into_iter()
            .map(|mb| {
                let c = cfg_g_mb.clone();
                let label = if mb == 0 {
                    t(locale, TextKey::RecordDurationUnlimited).to_string()
                } else {
                    format!("{mb} MB")
                };
                super::DropdownOption {
                    id: format!("opt-gif-mb-{mb}"),
                    label,
                    selected: rec.gif_max_mb == mb,
                    on_select: Rc::new(move |cx| {
                        c.update(cx, |cfg, cx| {
                            cfg.update_setting(|s| s.capture.record.gif_max_mb = mb, false, cx);
                        });
                    }),
                }
            })
            .collect();

        let mp4_fps_opts = MP4_FPS_OPTIONS
            .into_iter()
            .map(|fps| {
                let c = cfg_m_fps.clone();
                super::DropdownOption {
                    id: format!("opt-mp4-fps-{fps}"),
                    label: t_args(locale, TextKey::RecordFpsChip, &[("fps", &fps.to_string())]),
                    selected: rec.mp4_fps == fps,
                    on_select: Rc::new(move |cx| {
                        c.update(cx, |cfg, cx| {
                            cfg.update_setting(|s| s.capture.record.mp4_fps = fps, false, cx);
                        });
                    }),
                }
            })
            .collect();

        let mp4_scale_opts = scale_choices
            .into_iter()
            .map(|sc| {
                let c = cfg_m_scale.clone();
                super::DropdownOption {
                    id: format!("opt-mp4-scale-{sc:?}"),
                    label: scale_label(sc).to_string(),
                    selected: rec.mp4_scale == sc,
                    on_select: Rc::new(move |cx| {
                        c.update(cx, |cfg, cx| {
                            cfg.update_setting(|s| s.capture.record.mp4_scale = sc, false, cx);
                        });
                    }),
                }
            })
            .collect();

        let mp4_q_opts = [Mp4Quality::Low, Mp4Quality::Standard, Mp4Quality::High]
            .into_iter()
            .map(|q| {
                let c = cfg_m_q.clone();
                let label = match q {
                    Mp4Quality::Low => t(locale, TextKey::RecordQualityLow).to_string(),
                    Mp4Quality::Standard => t(locale, TextKey::RecordQualityStandard).to_string(),
                    Mp4Quality::High => t(locale, TextKey::RecordQualityHigh).to_string(),
                };
                super::DropdownOption {
                    id: format!("opt-mp4-q-{q:?}"),
                    label,
                    selected: rec.mp4_quality == q,
                    on_select: Rc::new(move |cx| {
                        c.update(cx, |cfg, cx| {
                            cfg.update_setting(|s| s.capture.record.mp4_quality = q, false, cx);
                        });
                    }),
                }
            })
            .collect();

        let mp4_secs_opts = MP4_MAX_SECS_OPTIONS
            .into_iter()
            .map(|secs| {
                let c = cfg_m_sec.clone();
                super::DropdownOption {
                    id: format!("opt-mp4-secs-{secs}"),
                    label: dur_label(secs),
                    selected: rec.mp4_max_secs == secs,
                    on_select: Rc::new(move |cx| {
                        c.update(cx, |cfg, cx| {
                            cfg.update_setting(|s| s.capture.record.mp4_max_secs = secs, false, cx);
                        });
                    }),
                }
            })
            .collect();

        let rows = vec![
            format_row,
            dropdown_row(
                "rec-opt-gif-fps",
                t(locale, TextKey::SettingRecordGifFps),
                t_args(
                    locale,
                    TextKey::RecordFpsChip,
                    &[("fps", &rec.gif_fps.to_string())],
                ),
                gif_fps_opts,
            ),
            dropdown_row(
                "rec-opt-gif-scale",
                t(locale, TextKey::SettingRecordGifScale),
                scale_label(rec.gif_scale).to_string(),
                gif_scale_opts,
            ),
            dropdown_row(
                "rec-opt-gif-edge",
                t(locale, TextKey::SettingRecordGifMaxEdge),
                gif_edge_str,
                gif_edge_opts,
            ),
            dropdown_row(
                "rec-opt-gif-secs",
                t(locale, TextKey::SettingRecordGifMaxSecs),
                dur_label(rec.gif_max_secs),
                gif_secs_opts,
            ),
            dropdown_row(
                "rec-opt-gif-mb",
                t(locale, TextKey::SettingRecordGifMaxMb),
                gif_mb_str,
                gif_mb_opts,
            ),
            dropdown_row(
                "rec-opt-mp4-fps",
                t(locale, TextKey::SettingRecordMp4Fps),
                t_args(
                    locale,
                    TextKey::RecordFpsChip,
                    &[("fps", &rec.mp4_fps.to_string())],
                ),
                mp4_fps_opts,
            ),
            dropdown_row(
                "rec-opt-mp4-scale",
                t(locale, TextKey::SettingRecordMp4Scale),
                scale_label(rec.mp4_scale).to_string(),
                mp4_scale_opts,
            ),
            dropdown_row(
                "rec-opt-mp4-q",
                t(locale, TextKey::SettingRecordMp4Quality),
                mp4_q_str,
                mp4_q_opts,
            ),
            dropdown_row(
                "rec-opt-mp4-secs",
                t(locale, TextKey::SettingRecordMp4MaxSecs),
                dur_label(rec.mp4_max_secs),
                mp4_secs_opts,
            ),
            toggle_card_row(
                "toggle-rec-cursor",
                t(locale, TextKey::SettingRecordCursor),
                None,
                rec.record_cursor,
                style,
                move |cx| {
                    cfg_cur.update(cx, |cfg, cx| {
                        cfg.update_setting(
                            |s| s.capture.record.record_cursor = !s.capture.record.record_cursor,
                            false,
                            cx,
                        );
                    });
                },
                cx,
            ),
            toggle_card_row(
                "toggle-rec-ripple",
                t(locale, TextKey::SettingRecordClickHighlight),
                None,
                rec.click_highlight,
                style,
                move |cx| {
                    cfg_rip.update(cx, |cfg, cx| {
                        cfg.update_setting(
                            |s| {
                                s.capture.record.click_highlight = !s.capture.record.click_highlight
                            },
                            false,
                            cx,
                        );
                    });
                },
                cx,
            ),
            toggle_card_row(
                "toggle-rec-countdown",
                t(locale, TextKey::SettingRecordCountdown),
                None,
                rec.countdown_3s,
                style,
                move |cx| {
                    cfg_cd.update(cx, |cfg, cx| {
                        cfg.update_setting(
                            |s| s.capture.record.countdown_3s = !s.capture.record.countdown_3s,
                            false,
                            cx,
                        );
                    });
                },
                cx,
            ),
            toggle_card_row(
                "toggle-rec-mic",
                t(locale, TextKey::SettingRecordMic),
                None,
                rec.record_mic,
                style,
                move |cx| {
                    cfg_mic.update(cx, |cfg, cx| {
                        cfg.update_setting(
                            |s| s.capture.record.record_mic = !s.capture.record.record_mic,
                            false,
                            cx,
                        );
                    });
                },
                cx,
            ),
            toggle_card_row(
                "toggle-rec-sys-audio",
                t(locale, TextKey::SettingRecordSystemAudio),
                None,
                rec.record_system_audio,
                style,
                move |cx| {
                    cfg_sys.update(cx, |cfg, cx| {
                        cfg.update_setting(
                            |s| {
                                s.capture.record.record_system_audio =
                                    !s.capture.record.record_system_audio;
                            },
                            false,
                            cx,
                        );
                    });
                },
                cx,
            ),
        ];

        setting_card(style, rows)
    }

    pub(super) fn submit_new_category(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.new_cat_input.read(cx).text().trim().to_string();
        let color = self.new_cat_color.clone();
        let locale = self.config.read(cx).locale;
        let res = self.config.update(cx, |cfg, cx| {
            cfg.service
                .create_category(&name, &color, "tag")
                .map(|cat| {
                    if let Some(ss) = cfg.sync_store.clone()
                        && cfg.settings.sync.lan_enabled
                        && !cfg.settings.translation.offline_only
                    {
                        let s = cfg.settings.clone();
                        std::thread::spawn(move || {
                            ss.on_local_category_upserted(&cat, &s);
                        });
                    }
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
                    if let Some(ss) = cfg.sync_store.clone()
                        && cfg.settings.sync.lan_enabled
                        && !cfg.settings.translation.offline_only
                        && let Ok(cats) = cfg.service.list_custom_categories()
                        && let Some(cat) = cats.into_iter().find(|c| c.id == cat_id)
                    {
                        let s = cfg.settings.clone();
                        std::thread::spawn(move || {
                            ss.on_local_category_upserted(&cat, &s);
                        });
                    }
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
                                                                if let Some(ss) =
                                                                    cfg.sync_store.clone()
                                                                {
                                                                    let s = cfg.settings.clone();
                                                                    let cid_sync = cid.clone();
                                                                    std::thread::spawn(move || {
                                                                        ss.on_local_category_deleted(
                                                                            &cid_sync, &s,
                                                                        );
                                                                    });
                                                                }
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
