use std::rc::Rc;

use gpui::{AnyElement, Context, MouseButton, Window, div, prelude::*, px};
use snipark_domain::{
    CommandId, KeybindingProfile, ResolvedLocale, TranslationTargetLanguage, current_platform_tag,
};
use snipark_i18n::{TextKey, t, t_args};
use snipark_platform::{activate_settings_window, is_macos};
use snipark_storage::ClearRange;

use crate::shared::event_wake::format_bytes;
use crate::shared::icons::{Icon, icon};
use crate::shared::theme::{RADIUS_CHIP, RADIUS_MENU_ITEM, RADIUS_ROW, ThemeTokens};
use crate::shared::translation::localized_lang_name;
use crate::shared::ui_kit::{
    BannerTone, SolidButtonTone, format_keycap_label, raw_window_handle_of, solid_button,
    status_banner, subtle_button,
};

use super::SettingsWindowView;
use super::controls::{
    SegmentChoice, SettingsVisualStyle, card_control_row, form_field_row, section_label,
    segmented_control, setting_card, stat_card_row, toggle_card_row,
};

const GLOBAL_HOTKEY_COMMANDS: [(CommandId, bool); 3] = [
    (CommandId::TogglePanel, false),
    (CommandId::StartScreenshot, true),
    (CommandId::PinClipboard, true),
];

const PANEL_HOTKEY_COMMANDS: [CommandId; 14] = [
    CommandId::PasteSelected,
    CommandId::PastePlainText,
    CommandId::PasteKeepOpen,
    CommandId::CopySelected,
    CommandId::TranslateToggle,
    CommandId::AssignCategory,
    CommandId::FocusSearch,
    CommandId::TogglePin,
    CommandId::ToggleFavorite,
    CommandId::ToggleLock,
    CommandId::EditEntry,
    CommandId::DeleteEntry,
    CommandId::UndoDelete,
    CommandId::ToggleLargePreview,
];

fn format_held_modifiers_label(mods: gpui::Modifiers) -> String {
    let mac = is_macos();
    let mut parts = Vec::new();
    if mods.control {
        parts.push(if mac { "⌃" } else { "Ctrl" });
    }
    if mods.alt {
        parts.push(if mac { "⌥" } else { "Alt" });
    }
    if mods.shift {
        parts.push(if mac { "⇧" } else { "Shift" });
    }
    if mods.platform {
        parts.push(if mac { "⌘" } else { "Win" });
    }
    if mac { parts.join("") } else { parts.join("+") }
}

fn is_valid_endpoint_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return true;
    }
    trimmed.starts_with("https://") || trimmed.starts_with("http://")
}

impl SettingsWindowView {
    pub(super) fn render_history(
        &mut self,
        style: &SettingsVisualStyle,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = style.theme;
        let saved_settings = self.config.read(cx).settings.clone();
        let limits = self.draft_limits.clone();
        let is_dirty = limits != saved_settings.retention;
        let cfg = self.config.clone();
        let view = cx.entity();

        let days_row = card_control_row(
            theme,
            t(locale, TextKey::SettingRetentionDays),
            segmented_control(
                "seg-ret-days",
                style,
                [
                    (Some(7u32), "7d".to_string()),
                    (Some(30), "30d".to_string()),
                    (Some(90), "90d".to_string()),
                    (None, t(locale, TextKey::SettingUnlimited).to_string()),
                ]
                .into_iter()
                .map(|(val, label)| {
                    let ve = view.clone();
                    SegmentChoice {
                        id: format!("days-{val:?}"),
                        label,
                        active: limits.retention_days == val,
                        on_select: Rc::new(move |cx| {
                            ve.update(cx, |this, cx| {
                                this.draft_limits.retention_days = val;
                                this.recompute_prune_preview(cx);
                                cx.notify();
                            });
                        }),
                    }
                })
                .collect(),
                cx,
            ),
        );

        let entries_row = card_control_row(
            theme,
            t(locale, TextKey::SettingMaxEntries),
            segmented_control(
                "seg-max-entries",
                style,
                [
                    (Some(200u32), "200".to_string()),
                    (Some(1000), "1000".to_string()),
                    (Some(5000), "5000".to_string()),
                    (None, t(locale, TextKey::SettingUnlimited).to_string()),
                ]
                .into_iter()
                .map(|(val, label)| {
                    let ve = view.clone();
                    SegmentChoice {
                        id: format!("maxe-{val:?}"),
                        label,
                        active: limits.max_entries == val,
                        on_select: Rc::new(move |cx| {
                            ve.update(cx, |this, cx| {
                                this.draft_limits.max_entries = val;
                                this.recompute_prune_preview(cx);
                                cx.notify();
                            });
                        }),
                    }
                })
                .collect(),
                cx,
            ),
        );

        let mb = 1024u64 * 1024;
        let total_row = card_control_row(
            theme,
            t(locale, TextKey::SettingMaxTotalMb),
            segmented_control(
                "seg-max-total",
                style,
                [
                    (Some(256 * mb), "256 MiB".to_string()),
                    (Some(1024 * mb), "1 GiB".to_string()),
                    (Some(4096 * mb), "4 GiB".to_string()),
                    (None, t(locale, TextKey::SettingUnlimited).to_string()),
                ]
                .into_iter()
                .map(|(val, label)| {
                    let ve = view.clone();
                    SegmentChoice {
                        id: format!("maxb-{val:?}"),
                        label,
                        active: limits.max_total_bytes == val,
                        on_select: Rc::new(move |cx| {
                            ve.update(cx, |this, cx| {
                                this.draft_limits.max_total_bytes = val;
                                this.recompute_prune_preview(cx);
                                cx.notify();
                            });
                        }),
                    }
                })
                .collect(),
                cx,
            ),
        );

        let max_text_row = card_control_row(
            theme,
            t(locale, TextKey::SettingMaxTextMb),
            segmented_control(
                "seg-max-text",
                style,
                [
                    (mb, "1 MiB"),
                    (5 * mb, "5 MiB"),
                    (10 * mb, "10 MiB"),
                    (20 * mb, "20 MiB"),
                ]
                .into_iter()
                .map(|(val, label)| {
                    let ve = view.clone();
                    SegmentChoice {
                        id: format!("maxt-{val}"),
                        label: label.to_string(),
                        active: limits.max_text_bytes == val,
                        on_select: Rc::new(move |cx| {
                            ve.update(cx, |this, cx| {
                                this.draft_limits.max_text_bytes = val;
                                this.recompute_prune_preview(cx);
                                cx.notify();
                            });
                        }),
                    }
                })
                .collect(),
                cx,
            ),
        );

        let max_image_row = card_control_row(
            theme,
            t(locale, TextKey::SettingMaxImageMb),
            segmented_control(
                "seg-max-image",
                style,
                [
                    (5 * mb, "5 MiB"),
                    (20 * mb, "20 MiB"),
                    (50 * mb, "50 MiB"),
                    (100 * mb, "100 MiB"),
                ]
                .into_iter()
                .map(|(val, label)| {
                    let ve = view.clone();
                    SegmentChoice {
                        id: format!("maxi-{val}"),
                        label: label.to_string(),
                        active: limits.max_image_bytes == val,
                        on_select: Rc::new(move |cx| {
                            ve.update(cx, |this, cx| {
                                this.draft_limits.max_image_bytes = val;
                                this.recompute_prune_preview(cx);
                                cx.notify();
                            });
                        }),
                    }
                })
                .collect(),
                cx,
            ),
        );

        let prune_cnt = self.pending_prune_count.unwrap_or(0);
        let view_apply = view.clone();
        let view_cl1 = view.clone();
        let view_cl2 = view.clone();
        let view_cl3 = view.clone();
        let cfg_dedup = cfg.clone();

        let limits_action_row =
            div()
                .w_full()
                .min_w_0()
                .px(px(16.0))
                .py(px(12.0))
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(8.0))
                        .when(is_dirty, |el| el.child(unsaved_badge(theme, locale)))
                        .when(prune_cnt > 0, |el| {
                            let cnt_s = prune_cnt.to_string();
                            el.child(div().text_size(px(12.0)).text_color(theme.warning).child(
                                t_args(locale, TextKey::SettingPrunePreview, &[("count", &cnt_s)]),
                            ))
                        }),
                )
                .child(solid_button(
                    "apply-limits-btn",
                    t(
                        locale,
                        if prune_cnt > 0 {
                            TextKey::SettingPruneConfirm
                        } else {
                            TextKey::SettingApplyLimits
                        },
                    ),
                    if prune_cnt > 0 {
                        SolidButtonTone::Danger
                    } else {
                        SolidButtonTone::Primary
                    },
                    is_dirty || prune_cnt > 0,
                    Some(Icon::Check),
                    theme,
                    move |_, cx| {
                        view_apply.update(cx, |this, cx| {
                            let next_limits = this.draft_limits.clone();
                            this.config.update(cx, |cfg, cx| {
                                cfg.update_setting(|s| s.retention = next_limits, true, cx);
                            });
                            this.pending_prune_count = None;
                            this.refresh_storage_stats(cx);
                            this.set_status_banner(
                                t(locale, TextKey::ToastSaved).to_string(),
                                BannerTone::Success,
                                cx,
                            );
                        });
                    },
                ))
                .into_any_element();

        let clear_trigger = |id: &'static str,
                             key: TextKey,
                             range: ClearRange,
                             ve: gpui::Entity<SettingsWindowView>| {
            subtle_button(
                id,
                t(locale, key),
                true,
                Some(Icon::Trash),
                Some(theme.danger.opacity(0.28)),
                theme,
                move |_, cx| {
                    ve.update(cx, |this, cx| {
                        let cnt = this
                            .config
                            .read(cx)
                            .service
                            .preview_clear_range(range)
                            .unwrap_or(0);
                        if cnt == 0 {
                            this.pending_clear_confirm = None;
                            this.set_status_banner(
                                t(locale, TextKey::SettingClearNothing).to_string(),
                                BannerTone::Info,
                                cx,
                            );
                        } else {
                            this.pending_clear_confirm = Some((range, cnt));
                            cx.notify();
                        }
                    });
                },
            )
        };

        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(setting_card(
                style,
                vec![toggle_card_row(
                    "toggle-dedup",
                    t(locale, TextKey::SettingDeduplicate),
                    None,
                    saved_settings.deduplicate,
                    style,
                    move |cx| {
                        cfg_dedup.update(cx, |cfg, cx| {
                            cfg.update_setting(|s| s.deduplicate = !s.deduplicate, false, cx);
                        });
                    },
                    cx,
                )],
            ))
            .child(setting_card(
                style,
                vec![
                    days_row,
                    entries_row,
                    total_row,
                    max_text_row,
                    max_image_row,
                    limits_action_row,
                ],
            ))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(clear_trigger(
                        "clr-1h",
                        TextKey::SettingClearLastHour,
                        ClearRange::LastHour,
                        view_cl1,
                    ))
                    .child(clear_trigger(
                        "clr-today",
                        TextKey::SettingClearToday,
                        ClearRange::Today,
                        view_cl2,
                    ))
                    .child(clear_trigger(
                        "clr-all",
                        TextKey::SettingClearAll,
                        ClearRange::AllUnprotected,
                        view_cl3,
                    )),
            )
            .when_some(self.pending_clear_confirm, |el, (range, cnt)| {
                let cnt_s = cnt.to_string();
                let view_ok = view.clone();
                let view_cancel = view.clone();
                el.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .p(px(12.0))
                        .rounded(px(RADIUS_ROW))
                        .bg(theme.danger_soft)
                        .border_1()
                        .border_color(theme.danger.opacity(0.28))
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(12.0))
                                .line_height(px(17.0))
                                .text_color(theme.danger)
                                .child(t_args(
                                    locale,
                                    TextKey::SettingClearImpact,
                                    &[("count", &cnt_s)],
                                )),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(solid_button(
                                    "confirm-clear-range",
                                    t(locale, TextKey::CmdDelete),
                                    SolidButtonTone::Danger,
                                    true,
                                    Some(Icon::Trash),
                                    theme,
                                    move |_, cx| {
                                        view_ok.update(cx, |this, cx| {
                                            let res = this.config.update(cx, |cfg, cx| {
                                                cfg.service
                                                    .clear_range(range)
                                                    .map(|_| {
                                                        cfg.reload_data(true, cx);
                                                    })
                                                    .map_err(|e| cfg.localize_app_error(&e))
                                            });
                                            this.pending_clear_confirm = None;
                                            this.refresh_storage_stats(cx);
                                            match res {
                                                Ok(()) => this.set_status_banner(
                                                    t(locale, TextKey::ToastSaved).to_string(),
                                                    BannerTone::Success,
                                                    cx,
                                                ),
                                                Err(err) => this.set_status_banner(
                                                    err,
                                                    BannerTone::Error,
                                                    cx,
                                                ),
                                            }
                                        });
                                    },
                                ))
                                .child(subtle_button(
                                    "cancel-clear-range",
                                    t(locale, TextKey::PreviewCancel),
                                    true,
                                    None,
                                    None,
                                    theme,
                                    move |_, cx| {
                                        view_cancel.update(cx, |this, cx| {
                                            this.pending_clear_confirm = None;
                                            cx.notify();
                                        });
                                    },
                                )),
                        ),
                )
            })
            .into_any_element()
    }

    pub(super) fn submit_add_blacklist(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let app = self.blacklist_input.read(cx).text().trim().to_string();
        if app.is_empty() {
            return;
        }
        let locale = self.config.read(cx).locale;
        let res = self.config.update(cx, |cfg, cx| {
            cfg.service
                .add_to_blacklist(&app)
                .map(|_| {
                    cfg.refresh_settings_from_service(cx);
                })
                .map_err(|e| cfg.localize_app_error(&e))
        });
        match res {
            Ok(()) => {
                self.blacklist_input
                    .update(cx, |inp, cx| inp.clear(window, cx));
                self.set_status_banner(
                    t_args(locale, TextKey::ToastBlacklistAdded, &[("app", &app)]),
                    BannerTone::Success,
                    cx,
                );
            }
            Err(err) => {
                self.set_status_banner(err, BannerTone::Error, cx);
            }
        }
    }

    pub(super) fn render_privacy(
        &self,
        style: &SettingsVisualStyle,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = style.theme;
        let (privacy, is_paused) = {
            let cfg = self.config.read(cx);
            (cfg.settings.privacy.clone(), cfg.is_paused())
        };
        let cfg = self.config.clone();
        let cfg_skip = cfg.clone();
        let cfg_hide = cfg.clone();
        let cfg_pause = cfg.clone();
        let view_bl = cx.entity();

        let pause_card = setting_card(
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
                    .py(px(11.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(icon(
                                if is_paused {
                                    Icon::Pause
                                } else {
                                    Icon::Clipboard
                                },
                                13.5,
                                if is_paused {
                                    theme.warning
                                } else {
                                    theme.success
                                },
                            ))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(theme.text_primary)
                                    .child(t(
                                        locale,
                                        if is_paused {
                                            TextKey::TrayStatusPaused
                                        } else {
                                            TextKey::TrayStatusRecording
                                        },
                                    )),
                            ),
                    )
                    .child(if is_paused {
                        let view_res = cx.entity();
                        solid_button(
                            "privacy-resume-btn",
                            t(locale, TextKey::PausedBannerResume),
                            SolidButtonTone::Primary,
                            true,
                            Some(Icon::Play),
                            theme,
                            move |_, cx| {
                                let res = cfg_pause.update(cx, |cfg, cx| {
                                    cfg.service
                                        .resume_capture()
                                        .map(|_| cfg.refresh_settings_from_service(cx))
                                        .map_err(|e| cfg.localize_app_error(&e))
                                });
                                if let Err(err) = res {
                                    view_res.update(cx, |this, cx| {
                                        this.set_status_banner(err, BannerTone::Error, cx);
                                    });
                                }
                            },
                        )
                    } else {
                        let cfg_p15 = cfg_pause.clone();
                        let view_p15 = cx.entity();
                        let view_pman = cx.entity();
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(subtle_button(
                                "privacy-pause-15m",
                                t(locale, TextKey::TrayPause15m),
                                true,
                                Some(Icon::Pause),
                                Some(theme.divider),
                                theme,
                                move |_, cx| {
                                    let res = cfg_p15.update(cx, |cfg, cx| {
                                        cfg.service
                                            .pause_capture(Some(15))
                                            .map(|_| cfg.refresh_settings_from_service(cx))
                                            .map_err(|e| cfg.localize_app_error(&e))
                                    });
                                    if let Err(err) = res {
                                        view_p15.update(cx, |this, cx| {
                                            this.set_status_banner(err, BannerTone::Error, cx);
                                        });
                                    }
                                },
                            ))
                            .child(subtle_button(
                                "privacy-pause-manual",
                                t(locale, TextKey::TrayPauseManual),
                                true,
                                None,
                                Some(theme.divider),
                                theme,
                                move |_, cx| {
                                    let res = cfg_pause.update(cx, |cfg, cx| {
                                        cfg.service
                                            .pause_capture(None)
                                            .map(|_| cfg.refresh_settings_from_service(cx))
                                            .map_err(|e| cfg.localize_app_error(&e))
                                    });
                                    if let Err(err) = res {
                                        view_pman.update(cx, |this, cx| {
                                            this.set_status_banner(err, BannerTone::Error, cx);
                                        });
                                    }
                                },
                            ))
                            .into_any_element()
                    })
                    .into_any_element(),
            ],
        );

        let mut col = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(section_label(
                theme,
                t(locale, TextKey::SettingPrivacyPauseSection),
            ))
            .child(pause_card);

        if is_macos() {
            col = col.child(self.render_accessibility_card(style, locale, cx));
        }

        col = col
            .child(setting_card(
                style,
                vec![
                    toggle_card_row(
                        "toggle-skip-sens",
                        t(locale, TextKey::SettingSkipSensitive),
                        Some(t(locale, TextKey::SettingSkipSensitiveDesc)),
                        privacy.skip_sensitive_content,
                        style,
                        move |cx| {
                            cfg_skip.update(cx, |cfg, cx| {
                                cfg.update_setting(
                                    |s| {
                                        s.privacy.skip_sensitive_content =
                                            !s.privacy.skip_sensitive_content;
                                    },
                                    false,
                                    cx,
                                );
                            });
                        },
                        cx,
                    ),
                    toggle_card_row(
                        "toggle-hide-prev",
                        t(locale, TextKey::SettingHidePreview),
                        None,
                        privacy.hide_preview_content,
                        style,
                        move |cx| {
                            cfg_hide.update(cx, |cfg, cx| {
                                cfg.update_setting(
                                    |s| {
                                        s.privacy.hide_preview_content =
                                            !s.privacy.hide_preview_content;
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
            .child(section_label(
                theme,
                t(locale, TextKey::SettingBlacklistTitle),
            ))
            .child(setting_card(
                style,
                vec![
                    div()
                        .w_full()
                        .min_w_0()
                        .px(px(16.0))
                        .py(px(12.0))
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(div().flex_1().min_w_0().child(self.blacklist_input.clone()))
                        .child(solid_button(
                            "add-bl-btn",
                            t(locale, TextKey::SettingBlacklistAdd),
                            SolidButtonTone::Primary,
                            true,
                            Some(Icon::Plus),
                            theme,
                            move |window, cx| {
                                view_bl.update(cx, |this, cx| {
                                    this.submit_add_blacklist(window, cx);
                                });
                            },
                        ))
                        .into_any_element(),
                ],
            ));

        if privacy.app_blacklist.is_empty() {
            col = col.child(setting_card(
                style,
                vec![
                    div()
                        .w_full()
                        .px(px(16.0))
                        .py(px(14.0))
                        .text_size(px(12.5))
                        .text_color(theme.text_tertiary)
                        .child(t(locale, TextKey::SettingBlacklistEmpty))
                        .into_any_element(),
                ],
            ));
        } else {
            let bl_rows: Vec<AnyElement> = privacy
                .app_blacklist
                .into_iter()
                .enumerate()
                .map(|(i, item)| {
                    let cfg_rm = cfg.clone();
                    let target = item.clone();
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
                                .truncate()
                                .font_family("monospace")
                                .text_size(px(12.5))
                                .text_color(theme.text_primary)
                                .child(item),
                        )
                        .child(
                            div()
                                .id(gpui::SharedString::from(format!("rm-bl-{i}")))
                                .flex_shrink_0()
                                .cursor_pointer()
                                .px(px(10.0))
                                .py(px(4.0))
                                .rounded(px(RADIUS_CHIP))
                                .bg(theme.danger_soft)
                                .hover(|s| s.opacity(0.85))
                                .text_size(px(11.5))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.danger)
                                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                    let cfg_c = cfg_rm.clone();
                                    let tgt = target.clone();
                                    cx.defer(move |cx| {
                                        cfg_c.update(cx, |cfg, cx| {
                                            cfg.update_setting(
                                                |s| {
                                                    s.privacy.app_blacklist.retain(|x| x != &tgt);
                                                },
                                                false,
                                                cx,
                                            );
                                        });
                                    });
                                })
                                .child(t(locale, TextKey::SettingBlacklistRemove)),
                        )
                        .into_any_element()
                })
                .collect();
            col = col.child(setting_card(style, bl_rows));
        }

        col.into_any_element()
    }

    pub(super) fn toggle_hotkey_recording(
        &mut self,
        cmd: CommandId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.recording_command.as_ref() == Some(&cmd) {
            self.cancel_hotkey_recording(cx);
            return;
        }
        if self.recording_command.is_none() {
            self.config.read(cx).suspend_global_hotkeys();
        }
        self.recording_command = Some(cmd);
        self.held_modifiers = gpui::Modifiers::default();
        self.status_banner = None;
        if let Some(raw) = raw_window_handle_of(window) {
            activate_settings_window(raw);
        }
        window.activate_window();
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    pub(super) fn cancel_hotkey_recording(&mut self, cx: &mut Context<Self>) {
        if self.recording_command.take().is_some() {
            self.held_modifiers = gpui::Modifiers::default();
            self.config.read(cx).resume_global_hotkeys();
            cx.notify();
        }
    }

    pub(super) fn render_hotkeys(
        &self,
        style: &SettingsVisualStyle,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = style.theme;
        let (profile, last_hotkey_error) = {
            let cfg = self.config.read(cx);
            (cfg.keybindings.clone(), cfg.last_hotkey_error.clone())
        };
        let recording = self.recording_command.clone();
        let held_label = format_held_modifiers_label(self.held_modifiers);
        let cfg = self.config.clone();
        let view = cx.entity();

        let render_hk_row = |cmd: CommandId, allow_clear: bool| -> AnyElement {
            let is_rec = recording.as_ref() == Some(&cmd);
            let label = cfg.read(cx).localize_command_name(&cmd);
            let bound_raw = profile.primary_label(&cmd);
            let badge_text = if is_rec {
                if !held_label.is_empty() {
                    t_args(
                        locale,
                        TextKey::SettingHotkeysPressHeld,
                        &[("mods", &held_label)],
                    )
                } else {
                    t(locale, TextKey::SettingHotkeysRecording).to_string()
                }
            } else {
                bound_raw
                    .as_deref()
                    .map(format_keycap_label)
                    .unwrap_or_else(|| "—".to_string())
            };

            let cmd_badge = cmd.clone();
            let view_badge = view.clone();
            let cmd_rec = cmd.clone();
            let view_rec = view.clone();
            let cmd_clr = cmd.clone();
            let view_clr = view.clone();
            let cmd_rst = cmd.clone();
            let view_rst = view.clone();

            div()
                .mx(px(4.0))
                .my(px(2.0))
                .min_w_0()
                .rounded(px(RADIUS_MENU_ITEM))
                .px(px(12.0))
                .py(px(9.0))
                .bg(if is_rec {
                    theme.accent_soft
                } else {
                    gpui::transparent_black()
                })
                .hover(|s| if is_rec { s } else { s.bg(theme.row_hover_bg) })
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(13.0))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme.text_primary)
                        .child(label),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .id(gpui::SharedString::from(format!("hk-badge-{cmd:?}")))
                                .cursor_pointer()
                                .px(px(9.0))
                                .py(px(4.0))
                                .rounded(px(RADIUS_CHIP))
                                .bg(if is_rec {
                                    theme.accent_solid
                                } else {
                                    theme.keycap_bg
                                })
                                .border_1()
                                .border_color(if is_rec {
                                    theme.accent_solid
                                } else {
                                    theme.keycap_border
                                })
                                .hover(|s| s.opacity(0.88))
                                .font_family("monospace")
                                .text_size(px(11.5))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(if is_rec {
                                    theme.text_on_accent
                                } else {
                                    theme.text_primary
                                })
                                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                    let c = cmd_badge.clone();
                                    view_badge.update(cx, |this, cx| {
                                        this.toggle_hotkey_recording(c, window, cx);
                                    });
                                })
                                .child(badge_text),
                        )
                        .child(subtle_button(
                            gpui::SharedString::from(format!("hk-rec-{cmd:?}")),
                            t(
                                locale,
                                if is_rec {
                                    TextKey::SettingHotkeysCancel
                                } else {
                                    TextKey::SettingHotkeysRecord
                                },
                            ),
                            true,
                            None,
                            None,
                            theme,
                            move |window, cx| {
                                let c = cmd_rec.clone();
                                view_rec.update(cx, |this, cx| {
                                    this.toggle_hotkey_recording(c, window, cx);
                                });
                            },
                        ))
                        .when(allow_clear && bound_raw.is_some(), |el| {
                            el.child(subtle_button(
                                gpui::SharedString::from(format!("hk-clr-{cmd:?}")),
                                t(locale, TextKey::SettingHotkeysClear),
                                true,
                                None,
                                None,
                                theme,
                                move |_, cx| {
                                    let c = cmd_clr.clone();
                                    view_clr.update(cx, |this, cx| {
                                        this.cancel_hotkey_recording(cx);
                                        let res = this
                                            .config
                                            .update(cx, |cfg, cx| cfg.clear_hotkey_command(c, cx));
                                        match res {
                                            Ok(()) => this.set_status_banner(
                                                t(locale, TextKey::ToastSaved).to_string(),
                                                BannerTone::Success,
                                                cx,
                                            ),
                                            Err(err) => {
                                                this.set_status_banner(err, BannerTone::Error, cx)
                                            }
                                        }
                                    });
                                },
                            ))
                        })
                        .child(subtle_button(
                            gpui::SharedString::from(format!("hk-rst-{cmd:?}")),
                            t(locale, TextKey::SettingHotkeysResetOne),
                            true,
                            None,
                            None,
                            theme,
                            move |_, cx| {
                                let c = cmd_rst.clone();
                                view_rst.update(cx, |this, cx| {
                                    this.cancel_hotkey_recording(cx);
                                    let res = this
                                        .config
                                        .update(cx, |cfg, cx| cfg.reset_hotkey_command(c, cx));
                                    match res {
                                        Ok(()) => this.set_status_banner(
                                            t(locale, TextKey::ToastSaved).to_string(),
                                            BannerTone::Success,
                                            cx,
                                        ),
                                        Err(err) => {
                                            this.set_status_banner(err, BannerTone::Error, cx)
                                        }
                                    }
                                });
                            },
                        )),
                )
                .into_any_element()
        };

        let global_rows: Vec<AnyElement> = GLOBAL_HOTKEY_COMMANDS
            .into_iter()
            .map(|(cmd, allow_clear)| render_hk_row(cmd, allow_clear))
            .collect();

        let panel_rows: Vec<AnyElement> = PANEL_HOTKEY_COMMANDS
            .into_iter()
            .map(|cmd| render_hk_row(cmd, true))
            .collect();

        let view_rst_all = view.clone();
        let view_exp = view.clone();

        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .when_some(last_hotkey_error, |el, err| {
                el.child(status_banner(
                    BannerTone::Error,
                    t_args(
                        locale,
                        TextKey::SettingHotkeysGlobalWarn,
                        &[("error", &err)],
                    ),
                    theme,
                    None,
                ))
            })
            .child(section_label(
                theme,
                t(locale, TextKey::SettingHotkeysGlobal),
            ))
            .child(setting_card(style, global_rows))
            .child(section_label(
                theme,
                t(locale, TextKey::SettingHotkeysPanel),
            ))
            .child(setting_card(style, panel_rows))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(subtle_button(
                        "hk-reset-all",
                        t(locale, TextKey::SettingHotkeysResetAll),
                        true,
                        Some(Icon::Refresh),
                        Some(theme.divider),
                        theme,
                        move |_, cx| {
                            view_rst_all.update(cx, |this, cx| {
                                this.cancel_hotkey_recording(cx);
                                let defaults =
                                    KeybindingProfile::default_for_platform(current_platform_tag());
                                let res = this.config.update(cx, |cfg, cx| {
                                    cfg.apply_keybindings_atomic(defaults, cx)
                                });
                                match res {
                                    Ok(()) => this.set_status_banner(
                                        t(locale, TextKey::ToastHotkeysReset).to_string(),
                                        BannerTone::Success,
                                        cx,
                                    ),
                                    Err(err) => this.set_status_banner(err, BannerTone::Error, cx),
                                }
                            });
                        },
                    ))
                    .child(subtle_button(
                        "hk-export",
                        t(locale, TextKey::SettingHotkeysExport),
                        true,
                        None,
                        Some(theme.divider),
                        theme,
                        move |_, cx| {
                            view_exp.update(cx, |this, cx| {
                                let (prof, path) = {
                                    let cfg = this.config.read(cx);
                                    (
                                        cfg.keybindings.clone(),
                                        cfg.data_dir.join("keybindings-export.json"),
                                    )
                                };
                                match serde_json::to_string_pretty(&prof)
                                    .map_err(|e| e.to_string())
                                    .and_then(|json| {
                                        std::fs::write(&path, json).map_err(|e| e.to_string())
                                    }) {
                                    Ok(()) => this.set_status_banner(
                                        format!(
                                            "{}: {}",
                                            t(locale, TextKey::SettingHotkeysExport),
                                            path.display()
                                        ),
                                        BannerTone::Success,
                                        cx,
                                    ),
                                    Err(err) => this.set_status_banner(
                                        t_args(
                                            locale,
                                            TextKey::ErrActionFailed,
                                            &[("error", &err)],
                                        ),
                                        BannerTone::Error,
                                        cx,
                                    ),
                                }
                            });
                        },
                    )),
            )
            .into_any_element()
    }

    pub(super) fn save_translation_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ep = self.endpoint_input.read(cx).text().trim().to_string();
        let mdl = self.model_input.read(cx).text().trim().to_string();
        let key = self.api_key_input.read(cx).text().trim().to_string();
        let locale = self.config.read(cx).locale;

        if !is_valid_endpoint_url(&ep) {
            self.set_status_banner(
                t(locale, TextKey::SettingTranslationInvalidUrl).to_string(),
                BannerTone::Error,
                cx,
            );
            return;
        }

        let res = self.config.update(cx, |cfg, cx| {
            if !key.is_empty() {
                cfg.service
                    .save_translation_api_key(&key)
                    .map_err(|e| cfg.localize_app_error(&e))?;
            }
            cfg.update_setting(
                |s| {
                    s.translation.endpoint_url = ep;
                    s.translation.model = mdl;
                },
                false,
                cx,
            );
            Ok::<(), String>(())
        });

        match res {
            Ok(()) => {
                if !key.is_empty() {
                    self.api_key_input
                        .update(cx, |inp, cx| inp.clear(window, cx));
                }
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

    pub(super) fn run_translation_connection_test(&mut self, cx: &mut Context<Self>) {
        if self.testing_translation {
            return;
        }
        let ep = self.endpoint_input.read(cx).text().trim().to_string();
        let mdl = self.model_input.read(cx).text().trim().to_string();
        let api_key_raw = self.api_key_input.read(cx).text().trim().to_string();
        let (svc, loc, mut draft) = {
            let cfg = self.config.read(cx);
            (
                cfg.service.clone(),
                cfg.locale,
                cfg.settings.translation.clone(),
            )
        };

        if !is_valid_endpoint_url(&ep) {
            self.set_status_banner(
                t(loc, TextKey::SettingTranslationInvalidUrl).to_string(),
                BannerTone::Error,
                cx,
            );
            return;
        }

        draft.endpoint_url = ep;
        draft.model = mdl;
        let api_key_override = (!api_key_raw.is_empty()).then_some(api_key_raw);

        self.testing_translation = true;
        self.status_banner = None;
        cx.notify();

        let cfg = self.config.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    svc.test_translation_connection_draft(&draft, api_key_override.as_deref(), loc)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.testing_translation = false;
                match result {
                    Ok(resp) => {
                        this.set_status_banner(
                            t_args(
                                loc,
                                TextKey::SettingTranslationTestOk,
                                &[("reply", &resp.translated_text)],
                            ),
                            BannerTone::Success,
                            cx,
                        );
                    }
                    Err(err) => {
                        let msg = cfg.read(cx).localize_app_error(&err);
                        this.set_status_banner(
                            t_args(loc, TextKey::SettingTranslationTestFail, &[("error", &msg)]),
                            BannerTone::Error,
                            cx,
                        );
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn render_translation(
        &self,
        style: &SettingsVisualStyle,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = style.theme;
        let (ts, has_key) = {
            let cfg = self.config.read(cx);
            (
                cfg.settings.translation.clone(),
                cfg.service.has_translation_api_key(),
            )
        };
        let ep_draft = self.endpoint_input.read(cx).text().trim().to_string();
        let mdl_draft = self.model_input.read(cx).text().trim().to_string();
        let key_draft = self.api_key_input.read(cx).text().trim().to_string();
        let url_valid = is_valid_endpoint_url(&ep_draft);
        let is_dirty =
            ep_draft != ts.endpoint_url || mdl_draft != ts.model || !key_draft.is_empty();
        let api_key_masked = self.api_key_input.read(cx).is_masked();

        let cfg = self.config.clone();
        let cfg_en = cfg.clone();
        let cfg_off = cfg.clone();
        let cfg_sens = cfg.clone();

        let target_row = card_control_row(
            theme,
            t(locale, TextKey::SettingTranslationTargetLang),
            segmented_control(
                "seg-tr-lang",
                style,
                [
                    (
                        TranslationTargetLanguage::FollowUi,
                        t(locale, TextKey::SettingTranslationTargetFollowUi).to_string(),
                    ),
                    (
                        TranslationTargetLanguage::ZhCn,
                        localized_lang_name(TranslationTargetLanguage::ZhCn.code(locale), locale),
                    ),
                    (
                        TranslationTargetLanguage::EnUs,
                        localized_lang_name(TranslationTargetLanguage::EnUs.code(locale), locale),
                    ),
                    (
                        TranslationTargetLanguage::JaJp,
                        localized_lang_name(TranslationTargetLanguage::JaJp.code(locale), locale),
                    ),
                    (
                        TranslationTargetLanguage::KoKr,
                        localized_lang_name(TranslationTargetLanguage::KoKr.code(locale), locale),
                    ),
                ]
                .into_iter()
                .map(|(lang, label)| {
                    let cfg_c = cfg.clone();
                    SegmentChoice {
                        id: format!("tr-lang-{lang:?}"),
                        label,
                        active: ts.target_language == lang,
                        on_select: Rc::new(move |cx| {
                            cfg_c.update(cx, |cfg, cx| {
                                cfg.update_setting(
                                    |s| s.translation.target_language = lang,
                                    false,
                                    cx,
                                );
                            });
                        }),
                    }
                })
                .collect(),
                cx,
            ),
        );

        let timeout_row = card_control_row(
            theme,
            t(locale, TextKey::SettingTranslationTimeout),
            segmented_control(
                "seg-tr-timeout",
                style,
                [(5u64, "5s"), (15, "15s"), (30, "30s"), (60, "60s")]
                    .into_iter()
                    .map(|(secs, label)| {
                        let cfg_c = cfg.clone();
                        SegmentChoice {
                            id: format!("tr-to-{secs}"),
                            label: label.to_string(),
                            active: ts.timeout_secs == secs,
                            on_select: Rc::new(move |cx| {
                                cfg_c.update(cx, |cfg, cx| {
                                    cfg.update_setting(
                                        |s| s.translation.timeout_secs = secs,
                                        false,
                                        cx,
                                    );
                                });
                            }),
                        }
                    })
                    .collect(),
                cx,
            ),
        );

        let api_input_for_eye = self.api_key_input.clone();
        let eye_btn = div()
            .id("btn-toggle-apikey-mask")
            .flex_shrink_0()
            .cursor_pointer()
            .size(px(30.0))
            .rounded(px(RADIUS_CHIP))
            .bg(theme.chip_bg)
            .flex()
            .items_center()
            .justify_center()
            .hover(|s| s.bg(theme.row_hover_bg))
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                api_input_for_eye.update(cx, |inp, cx| {
                    let next = !inp.is_masked();
                    inp.set_masked(next, cx);
                });
            })
            .child(icon(
                if api_key_masked {
                    Icon::Eye
                } else {
                    Icon::EyeOff
                },
                14.0,
                theme.text_secondary,
            ));

        let view_clear_key = cx.entity();
        let api_trailing = div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(eye_btn)
            .when(has_key, |el| {
                el.child(subtle_button(
                    "btn-clear-api-key",
                    t(locale, TextKey::SettingTranslationClearKey),
                    true,
                    Some(Icon::Trash),
                    Some(theme.danger.opacity(0.28)),
                    theme,
                    move |_, cx| {
                        view_clear_key.update(cx, |this, cx| {
                            let res = this.config.update(cx, |cfg, cx| {
                                cfg.service
                                    .clear_translation_api_key()
                                    .map(|_| cx.notify())
                                    .map_err(|e| cfg.localize_app_error(&e))
                            });
                            match res {
                                Ok(()) => this.set_status_banner(
                                    t(locale, TextKey::SettingTranslationClearKeyDone).to_string(),
                                    BannerTone::Success,
                                    cx,
                                ),
                                Err(err) => this.set_status_banner(err, BannerTone::Error, cx),
                            }
                        });
                    },
                ))
            })
            .into_any_element();

        let view_save = cx.entity();
        let view_test = cx.entity();
        let can_test =
            !self.testing_translation && !ts.offline_only && url_valid && !ep_draft.is_empty();

        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(setting_card(
                style,
                vec![
                    toggle_card_row(
                        "toggle-tr-enable",
                        t(locale, TextKey::SettingTranslationEnable),
                        None,
                        ts.enabled,
                        style,
                        move |cx| {
                            cfg_en.update(cx, |cfg, cx| {
                                cfg.update_setting(
                                    |s| s.translation.enabled = !s.translation.enabled,
                                    false,
                                    cx,
                                );
                            });
                        },
                        cx,
                    ),
                    toggle_card_row(
                        "toggle-tr-offline",
                        t(locale, TextKey::SettingTranslationOfflineOnly),
                        None,
                        ts.offline_only,
                        style,
                        move |cx| {
                            cfg_off.update(cx, |cfg, cx| {
                                cfg.update_setting(
                                    |s| s.translation.offline_only = !s.translation.offline_only,
                                    false,
                                    cx,
                                );
                            });
                        },
                        cx,
                    ),
                    toggle_card_row(
                        "toggle-tr-sens",
                        t(locale, TextKey::SettingTranslationSensitiveConfirm),
                        None,
                        ts.require_sensitive_confirm,
                        style,
                        move |cx| {
                            cfg_sens.update(cx, |cfg, cx| {
                                cfg.update_setting(
                                    |s| {
                                        s.translation.require_sensitive_confirm =
                                            !s.translation.require_sensitive_confirm;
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
            .when(ts.offline_only, |el| {
                el.child(status_banner(
                    BannerTone::Info,
                    t(locale, TextKey::SettingTranslationOfflineNotice),
                    theme,
                    None,
                ))
            })
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .opacity(if ts.offline_only { 0.58 } else { 1.0 })
                    .child(setting_card(
                        style,
                        vec![
                            target_row,
                            timeout_row,
                            form_field_row(
                                theme,
                                t(locale, TextKey::SettingTranslationEndpoint),
                                self.endpoint_input.clone(),
                                None,
                                None,
                                (!url_valid)
                                    .then(|| t(locale, TextKey::SettingTranslationInvalidUrl)),
                            ),
                            form_field_row(
                                theme,
                                t(locale, TextKey::SettingTranslationModel),
                                self.model_input.clone(),
                                None,
                                None,
                                None,
                            ),
                            form_field_row(
                                theme,
                                t(locale, TextKey::SettingTranslationApiKey),
                                self.api_key_input.clone(),
                                Some(api_trailing),
                                has_key.then(|| t(locale, TextKey::SettingTranslationApiKeySaved)),
                                None,
                            ),
                        ],
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.0))
                    .child(solid_button(
                        "btn-save-translation",
                        t(locale, TextKey::SettingSave),
                        SolidButtonTone::Primary,
                        url_valid,
                        Some(Icon::Check),
                        theme,
                        move |window, cx| {
                            view_save.update(cx, |this, cx| {
                                this.save_translation_form(window, cx);
                            });
                        },
                    ))
                    .child(subtle_button(
                        "btn-test-translation",
                        t(
                            locale,
                            if self.testing_translation {
                                TextKey::SettingTranslationTesting
                            } else {
                                TextKey::SettingTranslationTestBtn
                            },
                        ),
                        can_test,
                        Some(Icon::Languages),
                        Some(theme.divider),
                        theme,
                        move |_, cx| {
                            view_test.update(cx, |this, cx| {
                                this.run_translation_connection_test(cx);
                            });
                        },
                    ))
                    .when(is_dirty, |el| el.child(unsaved_badge(theme, locale))),
            )
            .into_any_element()
    }

    pub(super) fn render_storage(
        &self,
        style: &SettingsVisualStyle,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = style.theme;
        let stats = &self.cached_storage_stats;
        let usage = &self.cached_usage_stats;
        let (show_freq, show_stats) = {
            let s = &self.config.read(cx).settings;
            (s.show_frequent_phrases, s.show_local_stats)
        };
        let cfg_freq = self.config.clone();
        let view_stats_toggle = cx.entity();
        let view_clean = cx.entity();
        let view_diag = cx.entity();

        let mut usage_rows: Vec<AnyElement> = vec![
            stat_card_row(
                theme,
                t(locale, TextKey::SettingStatsTotalCopies),
                usage.total_copies.to_string(),
            ),
            stat_card_row(
                theme,
                t(locale, TextKey::SettingStatsTodayCopies),
                usage.copies_today.to_string(),
            ),
        ];

        if !usage.top_sources.is_empty() {
            let max_src = usage
                .top_sources
                .iter()
                .map(|s| s.entry_count)
                .max()
                .unwrap_or(1)
                .max(1);
            let mut src_col = div().w_full().flex().flex_col().gap(px(6.0)).child(
                div()
                    .text_size(px(11.5))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(theme.text_secondary)
                    .child(t(locale, TextKey::SettingStatsTopSources)),
            );
            for src in &usage.top_sources {
                let ratio = (src.entry_count as f32 / max_src as f32).clamp(0.08, 1.0);
                let cnt_lbl = t_args(
                    locale,
                    TextKey::SettingStatsCountSuffix,
                    &[("count", &src.entry_count.to_string())],
                );
                src_col = src_col.child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(px(3.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(12.0))
                                        .text_color(theme.text_primary)
                                        .child(src.display_name.clone()),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .font_family("monospace")
                                        .text_size(px(11.0))
                                        .text_color(theme.text_tertiary)
                                        .child(cnt_lbl),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .h(px(4.5))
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
                        ),
                );
            }
            usage_rows.push(src_col.into_any_element());
        }

        if !usage.frequent_phrases.is_empty() {
            let mut phr_col = div().w_full().flex().flex_col().gap(px(5.0)).child(
                div()
                    .text_size(px(11.5))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(theme.text_secondary)
                    .child(t(locale, TextKey::SettingStatsTopPhrases)),
            );
            for phrase in &usage.frequent_phrases {
                let cnt_lbl = t_args(
                    locale,
                    TextKey::SettingStatsCountSuffix,
                    &[("count", &phrase.copy_count.to_string())],
                );
                phr_col = phr_col.child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .px(px(8.0))
                        .py(px(4.5))
                        .rounded(px(RADIUS_CHIP))
                        .bg(theme.input_bg)
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.0))
                                .text_color(theme.text_primary)
                                .child(phrase.summary.clone()),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .font_family("monospace")
                                .text_size(px(11.0))
                                .text_color(theme.accent)
                                .child(cnt_lbl),
                        ),
                );
            }
            usage_rows.push(phr_col.into_any_element());
        } else {
            usage_rows.push(
                div()
                    .text_size(px(11.5))
                    .text_color(theme.text_tertiary)
                    .child(t(locale, TextKey::SettingStatsEmpty))
                    .into_any_element(),
            );
        }

        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(setting_card(
                style,
                vec![
                    stat_card_row(
                        theme,
                        t(locale, TextKey::SettingStorageEntryCount),
                        stats.entry_count.to_string(),
                    ),
                    stat_card_row(
                        theme,
                        t(locale, TextKey::SettingStorageAttachCount),
                        stats.attachment_count.to_string(),
                    ),
                    stat_card_row(
                        theme,
                        t(locale, TextKey::SettingStorageDbSize),
                        format_bytes(stats.db_bytes),
                    ),
                    stat_card_row(
                        theme,
                        t(locale, TextKey::SettingStorageAttachSize),
                        format_bytes(stats.attachments_bytes),
                    ),
                ],
            ))
            .child(section_label(
                theme,
                t(locale, TextKey::SettingStatsSectionTitle),
            ))
            .child(setting_card(
                style,
                vec![
                    toggle_card_row(
                        "toggle-show-frequent-phrases",
                        t(locale, TextKey::SettingShowFrequentPhrases),
                        Some(t(locale, TextKey::SettingShowFrequentPhrasesDesc)),
                        show_freq,
                        style,
                        move |cx| {
                            cfg_freq.update(cx, |cfg, cx| {
                                cfg.update_setting(
                                    |s| s.show_frequent_phrases = !s.show_frequent_phrases,
                                    true,
                                    cx,
                                );
                            });
                        },
                        cx,
                    ),
                    toggle_card_row(
                        "toggle-show-local-stats",
                        t(locale, TextKey::SettingShowLocalStats),
                        Some(t(locale, TextKey::SettingShowLocalStatsDesc)),
                        show_stats,
                        style,
                        move |cx| {
                            view_stats_toggle.update(cx, |this, cx| {
                                this.config.update(cx, |cfg, cx| {
                                    cfg.update_setting(
                                        |s| s.show_local_stats = !s.show_local_stats,
                                        false,
                                        cx,
                                    );
                                });
                                this.refresh_storage_stats(cx);
                                cx.notify();
                            });
                        },
                        cx,
                    ),
                ],
            ))
            .when(show_stats, |el| {
                el.child(section_label(
                    theme,
                    t(locale, TextKey::SettingStatsCardTitle),
                ))
                .child(setting_card(style, usage_rows))
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(subtle_button(
                        "btn-clean-cache",
                        t(locale, TextKey::SettingStorageCleanCache),
                        true,
                        Some(Icon::Trash),
                        Some(theme.divider),
                        theme,
                        move |_, cx| {
                            view_clean.update(cx, |this, cx| {
                                let svc = this.config.read(cx).service.clone();
                                let res = svc
                                    .vacuum_and_clean()
                                    .map_err(|e| this.config.read(cx).localize_app_error(&e));
                                this.refresh_storage_stats(cx);
                                match res {
                                    Ok(freed) => {
                                        let size = format_bytes(freed);
                                        this.set_status_banner(
                                            t_args(
                                                locale,
                                                TextKey::SettingStorageCleanDone,
                                                &[("size", &size)],
                                            ),
                                            BannerTone::Success,
                                            cx,
                                        );
                                    }
                                    Err(err) => {
                                        this.set_status_banner(
                                            t_args(
                                                locale,
                                                TextKey::ErrActionFailed,
                                                &[("error", &err)],
                                            ),
                                            BannerTone::Error,
                                            cx,
                                        );
                                    }
                                }
                            });
                        },
                    ))
                    .child(solid_button(
                        "btn-export-diag",
                        t(locale, TextKey::SettingStorageExportDiag),
                        SolidButtonTone::Primary,
                        true,
                        Some(Icon::HardDrive),
                        theme,
                        move |_, cx| {
                            view_diag.update(cx, |this, cx| {
                                let (svc, path) = {
                                    let cfg = this.config.read(cx);
                                    (
                                        cfg.service.clone(),
                                        cfg.data_dir.join("snipark-diagnostics.json"),
                                    )
                                };
                                let write_res = svc
                                    .export_diagnostic_report()
                                    .map_err(|e| this.config.read(cx).localize_app_error(&e))
                                    .and_then(|rep| {
                                        serde_json::to_string_pretty(&rep)
                                            .map_err(|e| e.to_string())
                                    })
                                    .and_then(|json| {
                                        std::fs::write(&path, json).map_err(|e| e.to_string())
                                    });
                                match write_res {
                                    Ok(()) => this.set_status_banner(
                                        format!(
                                            "{}: {}",
                                            t(locale, TextKey::ToastExportedDiagnostics),
                                            path.display()
                                        ),
                                        BannerTone::Success,
                                        cx,
                                    ),
                                    Err(err) => this.set_status_banner(
                                        t_args(
                                            locale,
                                            TextKey::ErrActionFailed,
                                            &[("error", &err)],
                                        ),
                                        BannerTone::Error,
                                        cx,
                                    ),
                                }
                            });
                        },
                    )),
            )
            .into_any_element()
    }
}

fn unsaved_badge(theme: ThemeTokens, locale: ResolvedLocale) -> AnyElement {
    div()
        .px(px(8.0))
        .py(px(3.0))
        .rounded_full()
        .bg(theme.warning_soft)
        .text_size(px(11.0))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(theme.warning)
        .child(t(locale, TextKey::SettingUnsavedChanges))
        .into_any_element()
}
