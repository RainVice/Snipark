use std::fs;

use gpui::{
    AnyElement, Context, Entity, FocusHandle, Focusable, KeyDownEvent, MouseButton, Subscription,
    Window, div, prelude::*, px,
};

use snipark_domain::{
    CommandId, KeyChord, KeybindingProfile, LanguageSetting, Modifiers, PanelPlacementMode,
    PreviewDisplayMode, ResolvedLocale, RetentionLimits, ThemeMode, TranslationTargetLanguage,
    current_platform_tag,
};
use snipark_i18n::{TextKey, t, t_args};
use snipark_storage::ClearRange;

use crate::preview_view::format_bytes;
use crate::text_input::TextInput;
use crate::theme::{RADIUS_CHIP, RADIUS_ROW, ThemeTokens};
use crate::workspace::WorkspaceModel;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsTab {
    General,
    Window,
    Preview,
    Categories,
    History,
    Privacy,
    Hotkeys,
    Translation,
    Storage,
}

impl SettingsTab {
    const ALL: [Self; 9] = [
        Self::General,
        Self::Window,
        Self::Preview,
        Self::Categories,
        Self::History,
        Self::Privacy,
        Self::Hotkeys,
        Self::Translation,
        Self::Storage,
    ];

    fn title_key(self) -> TextKey {
        match self {
            Self::General => TextKey::SettingsTabGeneral,
            Self::Window => TextKey::SettingsTabWindow,
            Self::Preview => TextKey::SettingsTabPreview,
            Self::Categories => TextKey::SettingsTabCategories,
            Self::History => TextKey::SettingsTabHistory,
            Self::Privacy => TextKey::SettingsTabPrivacy,
            Self::Hotkeys => TextKey::SettingsTabHotkeys,
            Self::Translation => TextKey::SettingsTabTranslation,
            Self::Storage => TextKey::SettingsTabStorage,
        }
    }
}

/// Tabbed Preferences Window covering all 9 M1–M4 configuration pages (`doc/08-settings.md`).
/// Intentionally contains zero unshipped Sync or Screenshot stubs.
pub struct SettingsWindowView {
    workspace: Entity<WorkspaceModel>,
    focus_handle: FocusHandle,
    active_tab: SettingsTab,

    // Form inputs
    new_cat_input: Entity<TextInput>,
    blacklist_input: Entity<TextInput>,
    endpoint_input: Entity<TextInput>,
    model_input: Entity<TextInput>,
    api_key_input: Entity<TextInput>,

    // History limit draft state + prune preview confirmation
    draft_limits: RetentionLimits,
    pending_prune_count: Option<usize>,
    pending_clear_confirm: Option<(ClearRange, usize)>,

    // Hotkey recording state
    recording_command: Option<CommandId>,

    // Async translation test feedback & general status banner
    status_banner: Option<(String, bool)>,

    _subscriptions: Vec<Subscription>,
}

impl SettingsWindowView {
    pub fn new(
        workspace: Entity<WorkspaceModel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        let (settings, locale) = {
            let ws = workspace.read(cx);
            (ws.settings.clone(), ws.locale)
        };
        let tm = settings.theme;

        let new_cat_input =
            cx.new(|cx| TextInput::new(t(locale, TextKey::CatNamePlaceholder), false, tm, cx));
        let blacklist_input = cx.new(|cx| {
            TextInput::new(
                t(locale, TextKey::SettingBlacklistPlaceholder),
                false,
                tm,
                cx,
            )
        });
        let endpoint_input = cx.new(|cx| {
            let mut inp = TextInput::new("https://api.openai.com/v1", false, tm, cx);
            inp.set_text(settings.translation.endpoint_url.clone(), cx);
            inp
        });
        let model_input = cx.new(|cx| {
            let mut inp = TextInput::new("gpt-4o-mini", false, tm, cx);
            inp.set_text(settings.translation.model.clone(), cx);
            inp
        });
        let api_key_input = cx.new(|cx| TextInput::new("sk-...", true, tm, cx));

        let ws_obs = cx.observe(&workspace, |_, _, cx| cx.notify());
        let ws_close = workspace.clone();
        window.on_window_should_close(cx, move |_, cx| {
            ws_close.update(cx, |ws, _| {
                ws.settings_window = None;
            });
            true
        });

        Self {
            workspace,
            focus_handle,
            active_tab: SettingsTab::General,
            new_cat_input,
            blacklist_input,
            endpoint_input,
            model_input,
            api_key_input,
            draft_limits: settings.retention,
            pending_prune_count: None,
            pending_clear_confirm: None,
            recording_command: None,
            status_banner: None,
            _subscriptions: vec![ws_obs],
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(cmd) = self.recording_command.clone() else {
            return;
        };

        let ks = &event.keystroke;
        if ks.key == "escape" {
            self.recording_command = None;
            cx.notify();
            return;
        }
        if matches!(
            ks.key.as_str(),
            "control" | "shift" | "alt" | "platform" | "super" | "meta"
        ) {
            return;
        }

        let canonical_key = match ks.key.as_str() {
            "`" | "backquote" => "Backquote".to_string(),
            " " | "space" => "Space".to_string(),
            "enter" => "Enter".to_string(),
            "delete" => "Delete".to_string(),
            other => other.to_uppercase(),
        };

        let chord = KeyChord::new(
            Modifiers {
                ctrl: ks.modifiers.control,
                alt: ks.modifiers.alt,
                shift: ks.modifiers.shift,
                meta: ks.modifiers.platform,
            },
            canonical_key,
        );

        let result = self.workspace.update(cx, |ws, cx| {
            let mut next = ws.keybindings.clone();
            if let Some(entry) = next.bindings.iter_mut().find(|b| b.command == cmd) {
                entry.chords = vec![chord];
            }
            next.validate(current_platform_tag())
                .map_err(|e| e.to_string())?;
            ws.service
                .save_keybindings(&next)
                .map_err(|e| e.to_string())?;
            ws.keybindings = next;
            ws.hotkeys_need_refresh = true;
            cx.notify();
            Ok::<(), String>(())
        });

        self.recording_command = None;
        match result {
            Ok(()) => {
                let msg = t(self.workspace.read(cx).locale, TextKey::ToastSaved).to_string();
                self.status_banner = Some((msg, false));
            }
            Err(err) => {
                self.status_banner = Some((err, true));
            }
        }
        cx.notify();
    }

    fn render_tab_content(
        &mut self,
        theme: ThemeTokens,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match self.active_tab {
            SettingsTab::General => self.render_general(theme, locale, cx),
            SettingsTab::Window => self.render_window(theme, locale, cx),
            SettingsTab::Preview => self.render_preview(theme, locale, cx),
            SettingsTab::Categories => self.render_categories(theme, locale, cx),
            SettingsTab::History => self.render_history(theme, locale, cx),
            SettingsTab::Privacy => self.render_privacy(theme, locale, cx),
            SettingsTab::Hotkeys => self.render_hotkeys(theme, locale, cx),
            SettingsTab::Translation => self.render_translation(theme, locale, cx),
            SettingsTab::Storage => self.render_storage(theme, locale, cx),
        }
    }

    fn render_general(
        &self,
        theme: ThemeTokens,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let settings = self.workspace.read(cx).settings.clone();
        let ws_lang = self.workspace.clone();
        let ws_theme = self.workspace.clone();
        let ws_login = self.workspace.clone();
        let ws_cat = self.workspace.clone();

        div()
            .flex()
            .flex_col()
            .gap(px(16.0))
            .child(setting_group(
                theme,
                t(locale, TextKey::SettingLanguage),
                div().flex().flex_wrap().gap(px(8.0)).children(
                    [
                        (LanguageSetting::System, TextKey::SettingLanguageSystem),
                        (LanguageSetting::ZhCn, TextKey::SettingLanguageZhCn),
                        (LanguageSetting::EnUs, TextKey::SettingLanguageEnUs),
                    ]
                    .into_iter()
                    .map(move |(val, key)| {
                        let active = settings.language == val;
                        let ws_c = ws_lang.clone();
                        pill_button(
                            format!("lang-{val:?}"),
                            t(locale, key),
                            active,
                            theme,
                            move |cx| {
                                ws_c.update(cx, |ws, cx| {
                                    let mut next = ws.settings.clone();
                                    next.language = val;
                                    ws.apply_settings(next, false, cx);
                                });
                            },
                        )
                    }),
                ),
            ))
            .child(setting_group(
                theme,
                t(locale, TextKey::SettingTheme),
                div().flex().flex_wrap().gap(px(8.0)).children(
                    [
                        (ThemeMode::System, TextKey::SettingThemeSystem),
                        (ThemeMode::Light, TextKey::SettingThemeLight),
                        (ThemeMode::Dark, TextKey::SettingThemeDark),
                    ]
                    .into_iter()
                    .map(move |(val, key)| {
                        let active = settings.theme == val;
                        let ws_c = ws_theme.clone();
                        pill_button(
                            format!("theme-{val:?}"),
                            t(locale, key),
                            active,
                            theme,
                            move |cx| {
                                ws_c.update(cx, |ws, cx| {
                                    let mut next = ws.settings.clone();
                                    next.theme = val;
                                    ws.apply_settings(next, false, cx);
                                });
                            },
                        )
                    }),
                ),
            ))
            .child(toggle_row(
                "toggle-launch-login",
                t(locale, TextKey::SettingLaunchAtLogin),
                None,
                settings.launch_at_login,
                theme,
                move |cx| {
                    ws_login.update(cx, |ws, cx| {
                        let mut next = ws.settings.clone();
                        next.launch_at_login = !next.launch_at_login;
                        ws.apply_settings(next, false, cx);
                    });
                },
            ))
            .child(toggle_row(
                "toggle-remember-cat",
                t(locale, TextKey::SettingRememberLastCategory),
                None,
                settings.remember_last_category,
                theme,
                move |cx| {
                    ws_cat.update(cx, |ws, cx| {
                        let mut next = ws.settings.clone();
                        next.remember_last_category = !next.remember_last_category;
                        ws.apply_settings(next, false, cx);
                    });
                },
            ))
            .into_any_element()
    }

    fn render_window(
        &self,
        theme: ThemeTokens,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let current = self.workspace.read(cx).settings.placement;
        let ws = self.workspace.clone();

        let opts = [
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
        ];

        setting_group(
            theme,
            t(locale, TextKey::SettingPlacementMode),
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .children(opts.into_iter().enumerate().map(move |(i, (mode, key))| {
                    let active = current == mode;
                    let ws_c = ws.clone();
                    pill_button(
                        format!("place-{i}"),
                        t(locale, key),
                        active,
                        theme,
                        move |cx| {
                            ws_c.update(cx, |ws, cx| {
                                let mut next = ws.settings.clone();
                                next.placement = mode;
                                ws.apply_settings(next, false, cx);
                            });
                        },
                    )
                })),
        )
    }

    fn render_preview(
        &self,
        theme: ThemeTokens,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let current = self.workspace.read(cx).settings.preview_mode;
        let ws = self.workspace.clone();

        let opts = [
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
        ];

        setting_group(
            theme,
            t(locale, TextKey::SettingPreviewMode),
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .children(opts.into_iter().enumerate().map(move |(i, (mode, key))| {
                    let active = current == mode;
                    let ws_c = ws.clone();
                    pill_button(
                        format!("prev-{i}"),
                        t(locale, key),
                        active,
                        theme,
                        move |cx| {
                            ws_c.update(cx, |ws, cx| {
                                let mut next = ws.settings.clone();
                                next.preview_mode = mode;
                                ws.apply_settings(next, false, cx);
                            });
                        },
                    )
                })),
        )
    }

    fn render_categories(
        &self,
        theme: ThemeTokens,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let cats = self.workspace.read(cx).custom_categories.clone();
        let ws_del = self.workspace.clone();

        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .gap(px(8.0))
                    .child(div().flex_1().child(self.new_cat_input.clone()))
                    .child(
                        div()
                            .id("settings-add-cat")
                            .cursor_pointer()
                            .px(px(12.0))
                            .py(px(6.0))
                            .rounded(px(RADIUS_ROW))
                            .bg(theme.accent)
                            .text_size(px(12.0))
                            .text_color(theme.text_on_accent)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    let name = this.new_cat_input.read(cx).text().to_string();
                                    if !name.trim().is_empty() {
                                        this.workspace.update(cx, |ws, cx| {
                                            if ws
                                                .service
                                                .create_category(&name, "#1854B4", "tag")
                                                .is_ok()
                                            {
                                                ws.reload_data(true);
                                                cx.notify();
                                            }
                                        });
                                        this.new_cat_input.update(cx, |i, cx| i.clear(window, cx));
                                    }
                                }),
                            )
                            .child(t(locale, TextKey::CatAddCustom)),
                    ),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(theme.text_tertiary)
                    .child(t(locale, TextKey::CatDeleteConfirm)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .children(cats.into_iter().map(move |cat| {
                        let ws_c = ws_del.clone();
                        let cid = cat.id.clone();
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .px(px(10.0))
                            .py(px(8.0))
                            .rounded(px(RADIUS_ROW))
                            .bg(theme.input_bg)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .size(px(8.0))
                                            .rounded_full()
                                            .bg(theme.parse_hex_or_accent(&cat.color_hex)),
                                    )
                                    .child(div().text_size(px(13.0)).child(cat.name)),
                            )
                            .child(
                                div()
                                    .id(gpui::SharedString::from(format!("del-cat-{}", cat.id)))
                                    .cursor_pointer()
                                    .px(px(8.0))
                                    .py(px(3.0))
                                    .rounded(px(RADIUS_CHIP))
                                    .bg(theme.danger_soft)
                                    .text_size(px(11.0))
                                    .text_color(theme.danger)
                                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                        ws_c.update(cx, |ws, cx| {
                                            let _ = ws.service.delete_category(&cid);
                                            ws.reload_data(true);
                                            cx.notify();
                                        });
                                    })
                                    .child(t(locale, TextKey::CmdDelete)),
                            )
                    })),
            )
            .into_any_element()
    }

    fn render_history(
        &mut self,
        theme: ThemeTokens,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let dedup = self.workspace.read(cx).settings.deduplicate;
        let ws_dedup = self.workspace.clone();
        let limits = self.draft_limits.clone();

        let day_choices: [(Option<u32>, String); 4] = [
            (Some(7), "7d".into()),
            (Some(30), "30d".into()),
            (Some(90), "90d".into()),
            (None, t(locale, TextKey::SettingUnlimited).into()),
        ];
        let count_choices: [(Option<u32>, String); 4] = [
            (Some(200), "200".into()),
            (Some(1000), "1000".into()),
            (Some(5000), "5000".into()),
            (None, t(locale, TextKey::SettingUnlimited).into()),
        ];
        let cap_choices: [(Option<u64>, String); 4] = [
            (Some(256 * 1024 * 1024), "256 MiB".into()),
            (Some(1024 * 1024 * 1024), "1 GiB".into()),
            (Some(4 * 1024 * 1024 * 1024), "4 GiB".into()),
            (None, t(locale, TextKey::SettingUnlimited).into()),
        ];

        div()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(toggle_row(
                "toggle-dedup",
                t(locale, TextKey::SettingDeduplicate),
                None,
                dedup,
                theme,
                move |cx| {
                    ws_dedup.update(cx, |ws, cx| {
                        let mut next = ws.settings.clone();
                        next.deduplicate = !next.deduplicate;
                        ws.apply_settings(next, false, cx);
                    });
                },
            ))
            .child(setting_group(
                theme,
                t(locale, TextKey::SettingRetentionDays),
                div()
                    .flex()
                    .gap(px(6.0))
                    .children(day_choices.into_iter().enumerate().map(|(i, (val, lbl))| {
                        let active = limits.retention_days == val;
                        div()
                            .id(gpui::SharedString::from(format!("days-{i}")))
                            .cursor_pointer()
                            .px(px(10.0))
                            .py(px(5.0))
                            .rounded(px(RADIUS_ROW))
                            .bg(if active { theme.accent } else { theme.input_bg })
                            .text_size(px(12.0))
                            .text_color(if active {
                                theme.text_on_accent
                            } else {
                                theme.text_primary
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.draft_limits.retention_days = val;
                                    this.pending_prune_count = this
                                        .workspace
                                        .read(cx)
                                        .service
                                        .preview_retention_prune(&this.draft_limits)
                                        .ok();
                                    cx.notify();
                                }),
                            )
                            .child(lbl)
                    })),
            ))
            .child(setting_group(
                theme,
                t(locale, TextKey::SettingMaxEntries),
                div()
                    .flex()
                    .gap(px(6.0))
                    .children(
                        count_choices
                            .into_iter()
                            .enumerate()
                            .map(|(i, (val, lbl))| {
                                let active = limits.max_entries == val;
                                div()
                                    .id(gpui::SharedString::from(format!("maxe-{i}")))
                                    .cursor_pointer()
                                    .px(px(10.0))
                                    .py(px(5.0))
                                    .rounded(px(RADIUS_ROW))
                                    .bg(if active { theme.accent } else { theme.input_bg })
                                    .text_size(px(12.0))
                                    .text_color(if active {
                                        theme.text_on_accent
                                    } else {
                                        theme.text_primary
                                    })
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            this.draft_limits.max_entries = val;
                                            this.pending_prune_count = this
                                                .workspace
                                                .read(cx)
                                                .service
                                                .preview_retention_prune(&this.draft_limits)
                                                .ok();
                                            cx.notify();
                                        }),
                                    )
                                    .child(lbl)
                            }),
                    ),
            ))
            .child(setting_group(
                theme,
                t(locale, TextKey::SettingMaxTotalMb),
                div()
                    .flex()
                    .gap(px(6.0))
                    .children(cap_choices.into_iter().enumerate().map(|(i, (val, lbl))| {
                        let active = limits.max_total_bytes == val;
                        div()
                            .id(gpui::SharedString::from(format!("cap-{i}")))
                            .cursor_pointer()
                            .px(px(10.0))
                            .py(px(5.0))
                            .rounded(px(RADIUS_ROW))
                            .bg(if active { theme.accent } else { theme.input_bg })
                            .text_size(px(12.0))
                            .text_color(if active {
                                theme.text_on_accent
                            } else {
                                theme.text_primary
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.draft_limits.max_total_bytes = val;
                                    this.pending_prune_count = this
                                        .workspace
                                        .read(cx)
                                        .service
                                        .preview_retention_prune(&this.draft_limits)
                                        .ok();
                                    cx.notify();
                                }),
                            )
                            .child(lbl)
                    })),
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .id("apply-history-limits")
                            .cursor_pointer()
                            .px(px(12.0))
                            .py(px(6.0))
                            .rounded(px(RADIUS_ROW))
                            .bg(theme.accent)
                            .text_size(px(12.0))
                            .text_color(theme.text_on_accent)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    let limits = this.draft_limits.clone();
                                    this.workspace.update(cx, |ws, cx| {
                                        let mut next = ws.settings.clone();
                                        next.retention = limits;
                                        ws.apply_settings(next, true, cx);
                                    });
                                    this.pending_prune_count = None;
                                    this.status_banner = Some((
                                        t(this.workspace.read(cx).locale, TextKey::ToastSaved)
                                            .into(),
                                        false,
                                    ));
                                    cx.notify();
                                }),
                            )
                            .child(if self.pending_prune_count.unwrap_or(0) > 0 {
                                t(locale, TextKey::SettingPruneConfirm)
                            } else {
                                t(locale, TextKey::SettingApplyLimits)
                            }),
                    )
                    .when_some(self.pending_prune_count.filter(|&c| c > 0), |el, cnt| {
                        el.child(
                            div()
                                .text_size(px(12.0))
                                .text_color(theme.warning)
                                .child(t_args(
                                    locale,
                                    TextKey::SettingPrunePreview,
                                    &[("count", &cnt.to_string())],
                                )),
                        )
                    }),
            )
            // Quick clear buttons with explicit impact preview (08-settings.md)
            .child(
                div()
                    .pt(px(8.0))
                    .border_t_1()
                    .border_color(theme.divider)
                    .flex()
                    .flex_wrap()
                    .gap(px(8.0))
                    .children(
                        [
                            (ClearRange::LastHour, TextKey::SettingClearLastHour),
                            (ClearRange::Today, TextKey::SettingClearToday),
                            (ClearRange::AllUnprotected, TextKey::SettingClearAll),
                        ]
                        .into_iter()
                        .enumerate()
                        .map(|(i, (range, key))| {
                            div()
                                .id(gpui::SharedString::from(format!("clear-range-{i}")))
                                .cursor_pointer()
                                .px(px(10.0))
                                .py(px(5.0))
                                .rounded(px(RADIUS_ROW))
                                .bg(theme.danger_soft)
                                .text_size(px(12.0))
                                .text_color(theme.danger)
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        let count = this
                                            .workspace
                                            .read(cx)
                                            .service
                                            .preview_clear_range(range)
                                            .unwrap_or(0);
                                        this.pending_clear_confirm = Some((range, count));
                                        cx.notify();
                                    }),
                                )
                                .child(t(locale, key))
                        }),
                    ),
            )
            .when_some(self.pending_clear_confirm, |el, (range, cnt)| {
                el.child(
                    div()
                        .p(px(10.0))
                        .rounded(px(RADIUS_ROW))
                        .bg(theme.danger_soft)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(theme.danger)
                                .child(t_args(
                                    locale,
                                    TextKey::SettingClearImpact,
                                    &[("count", &cnt.to_string())],
                                )),
                        )
                        .child(
                            div()
                                .id("confirm-clear-range")
                                .cursor_pointer()
                                .px(px(10.0))
                                .py(px(4.0))
                                .rounded(px(RADIUS_CHIP))
                                .bg(theme.danger)
                                .text_size(px(11.0))
                                .text_color(theme.text_on_accent)
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        this.workspace.update(cx, |ws, cx| {
                                            let _ = ws.service.clear_range(range);
                                            ws.reload_data(false);
                                            cx.notify();
                                        });
                                        this.pending_clear_confirm = None;
                                        cx.notify();
                                    }),
                                )
                                .child(t(locale, TextKey::CmdDelete)),
                        ),
                )
            })
            .into_any_element()
    }

    fn render_privacy(
        &self,
        theme: ThemeTokens,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let privacy = self.workspace.read(cx).settings.privacy.clone();
        let ws_sens = self.workspace.clone();
        let ws_hide = self.workspace.clone();
        let ws_rem = self.workspace.clone();

        div()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(toggle_row(
                "toggle-skip-sensitive",
                t(locale, TextKey::SettingSkipSensitive),
                Some(t(locale, TextKey::SettingSkipSensitiveDesc)),
                privacy.skip_sensitive_content,
                theme,
                move |cx| {
                    ws_sens.update(cx, |ws, cx| {
                        let mut next = ws.settings.clone();
                        next.privacy.skip_sensitive_content = !next.privacy.skip_sensitive_content;
                        ws.apply_settings(next, false, cx);
                    });
                },
            ))
            .child(toggle_row(
                "toggle-hide-preview",
                t(locale, TextKey::SettingHidePreview),
                None,
                privacy.hide_preview_content,
                theme,
                move |cx| {
                    ws_hide.update(cx, |ws, cx| {
                        let mut next = ws.settings.clone();
                        next.privacy.hide_preview_content = !next.privacy.hide_preview_content;
                        ws.apply_settings(next, false, cx);
                    });
                },
            ))
            .child(setting_group(
                theme,
                t(locale, TextKey::SettingBlacklistTitle),
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.0))
                            .child(div().flex_1().child(self.blacklist_input.clone()))
                            .child(
                                div()
                                    .id("btn-add-blacklist")
                                    .cursor_pointer()
                                    .px(px(12.0))
                                    .py(px(6.0))
                                    .rounded(px(RADIUS_ROW))
                                    .bg(theme.accent)
                                    .text_size(px(12.0))
                                    .text_color(theme.text_on_accent)
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, window, cx| {
                                            let app =
                                                this.blacklist_input.read(cx).text().to_string();
                                            if !app.trim().is_empty() {
                                                this.workspace.update(cx, |ws, cx| {
                                                    let _ = ws.service.add_to_blacklist(&app);
                                                    ws.settings = ws.service.settings();
                                                    cx.notify();
                                                });
                                                this.blacklist_input
                                                    .update(cx, |i, cx| i.clear(window, cx));
                                            }
                                        }),
                                    )
                                    .child(t(locale, TextKey::SettingBlacklistAdd)),
                            ),
                    )
                    .child(if privacy.app_blacklist.is_empty() {
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.text_tertiary)
                            .child(t(locale, TextKey::SettingBlacklistEmpty))
                    } else {
                        div().flex().flex_col().gap(px(4.0)).children(
                            privacy
                                .app_blacklist
                                .into_iter()
                                .enumerate()
                                .map(move |(i, app)| {
                                    let ws_c = ws_rem.clone();
                                    let app_rm = app.clone();
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .px(px(10.0))
                                        .py(px(6.0))
                                        .rounded(px(RADIUS_ROW))
                                        .bg(theme.input_bg)
                                        .child(div().text_size(px(12.0)).child(app))
                                        .child(
                                            div()
                                                .id(gpui::SharedString::from(format!("rm-bl-{i}")))
                                                .cursor_pointer()
                                                .text_size(px(11.0))
                                                .text_color(theme.danger)
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    move |_, _, cx| {
                                                        ws_c.update(cx, |ws, cx| {
                                                            let mut next = ws.settings.clone();
                                                            next.privacy
                                                                .app_blacklist
                                                                .retain(|x| x != &app_rm);
                                                            ws.apply_settings(next, false, cx);
                                                        });
                                                    },
                                                )
                                                .child(t(locale, TextKey::SettingBlacklistRemove)),
                                        )
                                }),
                        )
                    }),
            ))
            .into_any_element()
    }

    fn render_hotkeys(
        &self,
        theme: ThemeTokens,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let profile = self.workspace.read(cx).keybindings.clone();
        let is_macos = profile.platform == "macos";
        let recording = self.recording_command.clone();

        let editable_cmds = [
            (CommandId::TogglePanel, t(locale, TextKey::TrayOpenPanel)),
            (CommandId::PasteSelected, t(locale, TextKey::CmdPaste)),
            (CommandId::PastePlainText, t(locale, TextKey::CmdPastePlain)),
            (CommandId::CopySelected, t(locale, TextKey::CmdCopy)),
            (
                CommandId::TranslateToggle,
                t(locale, TextKey::FooterTranslate),
            ),
            (CommandId::AssignCategory, t(locale, TextKey::CatManage)),
            (CommandId::TogglePin, t(locale, TextKey::CmdPin)),
            (CommandId::ToggleFavorite, t(locale, TextKey::CmdFavorite)),
        ];

        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .children(
                editable_cmds
                    .into_iter()
                    .enumerate()
                    .map(|(i, (cmd, label))| {
                        let current_chord = profile
                            .bindings
                            .iter()
                            .find(|b| b.command == cmd)
                            .and_then(|b| b.chords.first())
                            .map(|c| c.display_label(is_macos))
                            .unwrap_or_else(|| "—".into());
                        let is_rec = recording.as_ref() == Some(&cmd);
                        let cmd_clone = cmd.clone();

                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .px(px(10.0))
                            .py(px(7.0))
                            .rounded(px(RADIUS_ROW))
                            .bg(theme.input_bg)
                            .child(div().text_size(px(12.0)).child(label))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .px(px(8.0))
                                            .py(px(3.0))
                                            .rounded(px(RADIUS_CHIP))
                                            .bg(theme.panel_bg)
                                            .border_1()
                                            .border_color(if is_rec {
                                                theme.accent
                                            } else {
                                                theme.border
                                            })
                                            .font_family("monospace")
                                            .text_size(px(11.0))
                                            .child(if is_rec {
                                                t(locale, TextKey::SettingHotkeysRecording)
                                                    .to_string()
                                            } else {
                                                current_chord
                                            }),
                                    )
                                    .child(
                                        div()
                                            .id(gpui::SharedString::from(format!("rec-hk-{i}")))
                                            .cursor_pointer()
                                            .px(px(8.0))
                                            .py(px(3.0))
                                            .rounded(px(RADIUS_CHIP))
                                            .bg(theme.chip_bg)
                                            .text_size(px(11.0))
                                            .text_color(theme.text_secondary)
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, window, cx| {
                                                    this.recording_command =
                                                        Some(cmd_clone.clone());
                                                    window.focus(&this.focus_handle, cx);
                                                    cx.notify();
                                                }),
                                            )
                                            .child(t(locale, TextKey::SettingHotkeysRecord)),
                                    ),
                            )
                    }),
            )
            .child(
                div()
                    .pt(px(8.0))
                    .flex()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("hk-reset-all")
                            .cursor_pointer()
                            .px(px(10.0))
                            .py(px(5.0))
                            .rounded(px(RADIUS_ROW))
                            .bg(theme.chip_bg)
                            .text_size(px(12.0))
                            .text_color(theme.text_secondary)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    let def = KeybindingProfile::default_for_platform(
                                        current_platform_tag(),
                                    );
                                    this.workspace.update(cx, |ws, cx| {
                                        if ws.service.save_keybindings(&def).is_ok() {
                                            ws.keybindings = def;
                                            ws.hotkeys_need_refresh = true;
                                            cx.notify();
                                        }
                                    });
                                }),
                            )
                            .child(t(locale, TextKey::SettingHotkeysResetAll)),
                    )
                    .child(
                        div()
                            .id("hk-export")
                            .cursor_pointer()
                            .px(px(10.0))
                            .py(px(5.0))
                            .rounded(px(RADIUS_ROW))
                            .bg(theme.chip_bg)
                            .text_size(px(12.0))
                            .text_color(theme.text_secondary)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    let (data_dir, prof) = {
                                        let ws = this.workspace.read(cx);
                                        (ws.data_dir.clone(), ws.keybindings.clone())
                                    };
                                    let path = data_dir.join("keybindings-export.json");
                                    if let Ok(json) = serde_json::to_string_pretty(&prof)
                                        && fs::write(&path, json).is_ok()
                                    {
                                        this.status_banner =
                                            Some((format!("Saved: {}", path.display()), false));
                                        cx.notify();
                                    }
                                }),
                            )
                            .child(t(locale, TextKey::SettingHotkeysExport)),
                    ),
            )
            .into_any_element()
    }

    fn render_translation(
        &self,
        theme: ThemeTokens,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ts = self.workspace.read(cx).settings.translation.clone();
        let has_key = self.workspace.read(cx).service.has_translation_api_key();
        let ws_en = self.workspace.clone();
        let ws_off = self.workspace.clone();
        let ws_sens = self.workspace.clone();
        let ws_lang = self.workspace.clone();

        let langs = [
            (
                TranslationTargetLanguage::FollowUi,
                t(locale, TextKey::SettingTranslationTargetFollowUi),
            ),
            (TranslationTargetLanguage::ZhCn, "中文"),
            (TranslationTargetLanguage::EnUs, "English"),
            (TranslationTargetLanguage::JaJp, "日本語"),
            (TranslationTargetLanguage::KoKr, "한국어"),
        ];

        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(toggle_row(
                "toggle-trans-enable",
                t(locale, TextKey::SettingTranslationEnable),
                None,
                ts.enabled,
                theme,
                move |cx| {
                    ws_en.update(cx, |ws, cx| {
                        let mut next = ws.settings.clone();
                        next.translation.enabled = !next.translation.enabled;
                        ws.apply_settings(next, false, cx);
                    });
                },
            ))
            .child(toggle_row(
                "toggle-trans-offline",
                t(locale, TextKey::SettingTranslationOfflineOnly),
                None,
                ts.offline_only,
                theme,
                move |cx| {
                    ws_off.update(cx, |ws, cx| {
                        let mut next = ws.settings.clone();
                        next.translation.offline_only = !next.translation.offline_only;
                        ws.apply_settings(next, false, cx);
                    });
                },
            ))
            .child(toggle_row(
                "toggle-trans-sensitive",
                t(locale, TextKey::SettingTranslationSensitiveConfirm),
                None,
                ts.require_sensitive_confirm,
                theme,
                move |cx| {
                    ws_sens.update(cx, |ws, cx| {
                        let mut next = ws.settings.clone();
                        next.translation.require_sensitive_confirm =
                            !next.translation.require_sensitive_confirm;
                        ws.apply_settings(next, false, cx);
                    });
                },
            ))
            .child(setting_group(
                theme,
                t(locale, TextKey::SettingTranslationTargetLang),
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.0))
                    .children(langs.into_iter().enumerate().map(move |(i, (lang, lbl))| {
                        let active = ts.target_language == lang;
                        let ws_c = ws_lang.clone();
                        pill_button(format!("tlang-{i}"), lbl, active, theme, move |cx| {
                            ws_c.update(cx, |ws, cx| {
                                let mut next = ws.settings.clone();
                                next.translation.target_language = lang;
                                ws.apply_settings(next, false, cx);
                            });
                        })
                    })),
            ))
            .child(setting_group(
                theme,
                t(locale, TextKey::SettingTranslationEndpoint),
                self.endpoint_input.clone(),
            ))
            .child(setting_group(
                theme,
                t(locale, TextKey::SettingTranslationModel),
                self.model_input.clone(),
            ))
            .child(setting_group(
                theme,
                t(locale, TextKey::SettingTranslationApiKey),
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(self.api_key_input.clone())
                    .when(has_key, |el| {
                        el.child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme.success)
                                .child(t(locale, TextKey::SettingTranslationApiKeySaved)),
                        )
                    }),
            ))
            .child(
                div()
                    .flex()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("btn-save-translation")
                            .cursor_pointer()
                            .px(px(12.0))
                            .py(px(6.0))
                            .rounded(px(RADIUS_ROW))
                            .bg(theme.accent)
                            .text_size(px(12.0))
                            .text_color(theme.text_on_accent)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    let ep = this.endpoint_input.read(cx).text().trim().to_string();
                                    let model = this.model_input.read(cx).text().trim().to_string();
                                    let key = this.api_key_input.read(cx).text().trim().to_string();
                                    this.workspace.update(cx, |ws, cx| {
                                        let mut next = ws.settings.clone();
                                        next.translation.endpoint_url = ep;
                                        if !model.is_empty() {
                                            next.translation.model = model;
                                        }
                                        ws.apply_settings(next, false, cx);
                                        if !key.is_empty() {
                                            let _ = ws.service.save_translation_api_key(&key);
                                        }
                                    });
                                    this.api_key_input.update(cx, |i, cx| i.clear(window, cx));
                                    this.status_banner = Some((
                                        t(this.workspace.read(cx).locale, TextKey::ToastSaved)
                                            .into(),
                                        false,
                                    ));
                                    cx.notify();
                                }),
                            )
                            .child(t(locale, TextKey::ToastSaved)),
                    )
                    .child(
                        div()
                            .id("btn-test-translation")
                            .cursor_pointer()
                            .px(px(12.0))
                            .py(px(6.0))
                            .rounded(px(RADIUS_ROW))
                            .bg(theme.chip_bg)
                            .text_size(px(12.0))
                            .text_color(theme.text_primary)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    let (svc, rt, loc) = {
                                        let ws = this.workspace.read(cx);
                                        (ws.service.clone(), ws.runtime.clone(), ws.locale)
                                    };
                                    cx.spawn(async move |view, cx| {
                                        let (tx, rx) = tokio::sync::oneshot::channel();
                                        rt.spawn(async move {
                                            let res = svc.test_translation_connection(loc).await;
                                            let _ = tx.send(res);
                                        });
                                        if let Ok(res) = rx.await {
                                            let _ = view.update(cx, |this, cx| {
                                                match res {
                                                    Ok(resp) => {
                                                        let msg = t_args(
                                                            loc,
                                                            TextKey::SettingTranslationTestOk,
                                                            &[("reply", &resp.translated_text)],
                                                        );
                                                        this.status_banner = Some((msg, false));
                                                    }
                                                    Err(err) => {
                                                        let msg = t_args(
                                                            loc,
                                                            TextKey::SettingTranslationTestFail,
                                                            &[("error", &err.to_string())],
                                                        );
                                                        this.status_banner = Some((msg, true));
                                                    }
                                                }
                                                cx.notify();
                                            });
                                        }
                                    })
                                    .detach();
                                }),
                            )
                            .child(t(locale, TextKey::SettingTranslationTestBtn)),
                    ),
            )
            .into_any_element()
    }

    fn render_storage(
        &self,
        theme: ThemeTokens,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let stats = self.workspace.read(cx).service.storage_stats().unwrap_or(
            snipark_storage::StorageStats {
                db_bytes: 0,
                attachments_bytes: 0,
                entry_count: 0,
                attachment_count: 0,
            },
        );

        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(stat_row(
                theme,
                t(locale, TextKey::SettingStorageEntryCount),
                stats.entry_count.to_string(),
            ))
            .child(stat_row(
                theme,
                t(locale, TextKey::SettingStorageDbSize),
                format_bytes(stats.db_bytes),
            ))
            .child(stat_row(
                theme,
                t(locale, TextKey::SettingStorageAttachSize),
                format_bytes(stats.attachments_bytes),
            ))
            .child(
                div()
                    .pt(px(8.0))
                    .flex()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("btn-vacuum-cache")
                            .cursor_pointer()
                            .px(px(12.0))
                            .py(px(6.0))
                            .rounded(px(RADIUS_ROW))
                            .bg(theme.chip_bg)
                            .text_size(px(12.0))
                            .text_color(theme.text_primary)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    if let Ok(cleaned) =
                                        this.workspace.read(cx).service.vacuum_and_clean()
                                    {
                                        this.status_banner = Some((
                                            format!("Cleaned {}", format_bytes(cleaned)),
                                            false,
                                        ));
                                        cx.notify();
                                    }
                                }),
                            )
                            .child(t(locale, TextKey::SettingStorageCleanCache)),
                    )
                    .child(
                        div()
                            .id("btn-export-diag")
                            .cursor_pointer()
                            .px(px(12.0))
                            .py(px(6.0))
                            .rounded(px(RADIUS_ROW))
                            .bg(theme.accent)
                            .text_size(px(12.0))
                            .text_color(theme.text_on_accent)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    let (svc, dir, loc) = {
                                        let ws = this.workspace.read(cx);
                                        (ws.service.clone(), ws.data_dir.clone(), ws.locale)
                                    };
                                    if let Ok(report) = svc.export_diagnostic_report()
                                        && let Ok(json) = serde_json::to_string_pretty(&report)
                                    {
                                        let out = dir.join("snipark-diagnostics.json");
                                        if fs::write(&out, json).is_ok() {
                                            this.status_banner = Some((
                                                format!(
                                                    "{} ({})",
                                                    t(loc, TextKey::ToastExportedDiagnostics),
                                                    out.display()
                                                ),
                                                false,
                                            ));
                                            cx.notify();
                                        }
                                    }
                                }),
                            )
                            .child(t(locale, TextKey::SettingStorageExportDiag)),
                    ),
            )
            .into_any_element()
    }
}

impl Focusable for SettingsWindowView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SettingsWindowView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (theme_mode, locale) = {
            let ws = self.workspace.read(cx);
            (ws.settings.theme, ws.locale)
        };
        let theme = ThemeTokens::resolve(theme_mode, window.appearance());
        let content = self.render_tab_content(theme, locale, cx);
        let banner = self.status_banner.clone();

        div()
            .id("snipark-settings-window")
            .track_focus(&self.focus_handle)
            .size_full()
            .flex()
            .bg(theme.panel_bg)
            .text_color(theme.text_primary)
            .on_key_down(cx.listener(Self::on_key_down))
            // Left vertical nav rail (same canvas tone + hairline divider per interface-design)
            .child(
                div()
                    .w(px(176.0))
                    .flex_shrink_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .p(px(12.0))
                    .border_r_1()
                    .border_color(theme.divider)
                    .child(
                        div()
                            .px(px(8.0))
                            .pb(px(10.0))
                            .text_size(px(14.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.text_primary)
                            .child(t(locale, TextKey::SettingsTitle)),
                    )
                    .children(SettingsTab::ALL.into_iter().map(|tab| {
                        let active = self.active_tab == tab;
                        div()
                            .id(gpui::SharedString::from(format!("stab-{tab:?}")))
                            .cursor_pointer()
                            .px(px(10.0))
                            .py(px(7.0))
                            .rounded(px(RADIUS_ROW))
                            .bg(if active {
                                theme.row_selected_bg
                            } else {
                                gpui::transparent_black()
                            })
                            .hover(|s| if active { s } else { s.bg(theme.row_hover_bg) })
                            .text_size(px(13.0))
                            .font_weight(if active {
                                gpui::FontWeight::SEMIBOLD
                            } else {
                                gpui::FontWeight::NORMAL
                            })
                            .text_color(if active {
                                theme.accent
                            } else {
                                theme.text_secondary
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.active_tab = tab;
                                    this.recording_command = None;
                                    this.status_banner = None;
                                    cx.notify();
                                }),
                            )
                            .child(t(locale, tab.title_key()))
                    })),
            )
            // Right content workspace
            .child(
                div()
                    .id("settings-content-scroll")
                    .flex_1()
                    .h_full()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .p(px(20.0))
                    .child(
                        div()
                            .text_size(px(16.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.text_primary)
                            .child(t(locale, self.active_tab.title_key())),
                    )
                    .when_some(banner, |el, (msg, is_err)| {
                        el.child(
                            div()
                                .p(px(10.0))
                                .rounded(px(RADIUS_ROW))
                                .bg(if is_err {
                                    theme.danger_soft
                                } else {
                                    theme.success_soft
                                })
                                .text_size(px(12.0))
                                .text_color(if is_err { theme.danger } else { theme.success })
                                .child(msg),
                        )
                    })
                    .child(content),
            )
    }
}

fn setting_group(theme: ThemeTokens, label: &'static str, body: impl IntoElement) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            div()
                .text_size(px(12.0))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(theme.text_secondary)
                .child(label),
        )
        .child(body)
        .into_any_element()
}

fn pill_button(
    id: String,
    label: &'static str,
    active: bool,
    theme: ThemeTokens,
    on_click: impl Fn(&mut gpui::App) + 'static,
) -> AnyElement {
    div()
        .id(gpui::SharedString::from(id))
        .cursor_pointer()
        .px(px(12.0))
        .py(px(6.0))
        .rounded(px(RADIUS_ROW))
        .bg(if active { theme.accent } else { theme.input_bg })
        .border_1()
        .border_color(if active { theme.accent } else { theme.border })
        .text_size(px(12.0))
        .text_color(if active {
            theme.text_on_accent
        } else {
            theme.text_primary
        })
        .on_mouse_down(MouseButton::Left, move |_, _, cx| on_click(cx))
        .child(label)
        .into_any_element()
}

fn toggle_row(
    id: &'static str,
    label: &'static str,
    description: Option<&'static str>,
    checked: bool,
    theme: ThemeTokens,
    on_toggle: impl Fn(&mut gpui::App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .p(px(10.0))
        .rounded(px(RADIUS_ROW))
        .bg(theme.input_bg)
        .border_1()
        .border_color(theme.divider)
        .on_mouse_down(MouseButton::Left, move |_, _, cx| on_toggle(cx))
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(theme.text_primary)
                        .child(label),
                )
                .when_some(description, |el, desc| {
                    el.child(
                        div()
                            .text_size(px(11.0))
                            .text_color(theme.text_secondary)
                            .child(desc),
                    )
                }),
        )
        .child(
            div()
                .flex_shrink_0()
                .w(px(36.0))
                .h(px(20.0))
                .rounded_full()
                .p(px(2.0))
                .flex()
                .items_center()
                .justify_end()
                .when(!checked, |el| el.justify_start())
                .bg(if checked {
                    theme.accent
                } else {
                    theme.text_muted
                })
                .child(div().size(px(16.0)).rounded_full().bg(gpui::white())),
        )
        .into_any_element()
}

fn stat_row(theme: ThemeTokens, label: &'static str, value: String) -> AnyElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .px(px(12.0))
        .py(px(10.0))
        .rounded(px(RADIUS_ROW))
        .bg(theme.input_bg)
        .child(
            div()
                .text_size(px(13.0))
                .text_color(theme.text_secondary)
                .child(label),
        )
        .child(
            div()
                .font_family("monospace")
                .text_size(px(13.0))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(theme.text_primary)
                .child(value),
        )
        .into_any_element()
}
