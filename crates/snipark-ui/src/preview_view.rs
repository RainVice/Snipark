use std::path::Path;
use std::time::Duration;

use chrono::{DateTime, Utc};
use gpui::{
    Animation, AnimationExt, AnyElement, Context, Entity, FocusHandle, Focusable, KeyDownEvent,
    MouseButton, ObjectFit, Subscription, Window, div, ease_out_quint, img, prelude::*, px,
};

use snipark_application::TranslationViewState;
use snipark_domain::{ContentKind, Entry, ResolvedLocale, SourceConfidence};
use snipark_i18n::{TextKey, t, t_args};

use crate::icons::{Icon, icon};
use crate::theme::{RADIUS_CHIP, RADIUS_ROW, ThemeTokens};
use crate::workspace::{
    DismissPanel, WorkspaceModel, close_panel_and_preview_from, open_settings_window,
    schedule_dual_window_blur_check, schedule_idle_memory_trim,
};

const AUTO_DECODE_IMAGE_BUDGET_BYTES: u64 = 8 * 1024 * 1024;

/// Independent borderless adaptive frosted-glass side preview bubble (`doc/02-interaction.md` / D13).
/// Appears on demand for rich, multi-line, truncated, or translated entries without dismissing
/// the sibling main panel (P08).
pub struct PreviewBubbleView {
    workspace: Entity<WorkspaceModel>,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl PreviewBubbleView {
    pub fn new(
        workspace: Entity<WorkspaceModel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        let ws_obs = cx.observe(&workspace, |_, _, cx| cx.notify());

        let ws_act = workspace.clone();
        let fh_act = focus_handle.clone();
        let act_obs = cx.observe_window_activation(window, move |_, window, cx| {
            let active = window.is_window_active();
            ws_act.update(cx, |ws, _| {
                ws.preview_active = active;
            });
            if active && window.focused(cx).is_none() {
                window.focus(&fh_act, cx);
            }
            if !active {
                schedule_dual_window_blur_check(ws_act.clone(), cx);
            }
        });

        let ws_close = workspace.clone();
        window.on_window_should_close(cx, move |_, cx| {
            ws_close.update(cx, |ws, _| {
                ws.preview_window = None;
                ws.preview_active = false;
                ws.opening_preview = false;
                ws.bubble_bounds = None;
            });
            true
        });

        window.focus(&focus_handle, cx);

        Self {
            workspace,
            focus_handle,
            _subscriptions: vec![ws_obs, act_obs],
        }
    }

    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let in_translation = !matches!(
            self.workspace.read(cx).translation.state(),
            TranslationViewState::Idle
        );
        if in_translation {
            self.workspace
                .update(cx, |ws, cx| ws.return_translation_to_original(cx));
        } else {
            self.workspace.update(cx, |ws, cx| {
                close_panel_and_preview_from(ws, Some(window), cx);
            });
            schedule_idle_memory_trim(self.workspace.clone(), cx);
        }
    }

    fn on_dismiss_action(&mut self, _: &DismissPanel, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss(window, cx);
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let ks = &event.keystroke;
        let primary = if cfg!(target_os = "macos") {
            ks.modifiers.platform
        } else {
            ks.modifiers.control
        };

        match ks.key.as_str() {
            "escape" => {
                self.dismiss(window, cx);
                cx.stop_propagation();
            }
            "enter" => {
                let plain = ks.modifiers.shift;
                let keep = primary;
                self.workspace.update(cx, |ws, cx| {
                    ws.execute_paste_or_copy(plain, true, keep, Some(window), cx);
                });
                cx.stop_propagation();
            }
            "t" if primary => {
                self.workspace.update(cx, |ws, cx| {
                    ws.trigger_translation(false, cx);
                });
                cx.stop_propagation();
            }
            "c" if primary => {
                self.workspace.update(cx, |ws, cx| {
                    ws.execute_paste_or_copy(false, false, true, Some(window), cx);
                });
                cx.stop_propagation();
            }
            _ => {}
        }
    }
}

impl Focusable for PreviewBubbleView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for PreviewBubbleView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (
            theme_mode,
            locale,
            hide_preview,
            selected,
            translation_state,
            force_load_id,
            data_dir,
        ) = {
            let ws = self.workspace.read(cx);
            (
                ws.settings.theme,
                ws.locale,
                ws.settings.privacy.hide_preview_content,
                ws.selected_entry().cloned(),
                ws.translation.state().clone(),
                ws.force_load_large_image_id.clone(),
                ws.data_dir.clone(),
            )
        };
        let theme = ThemeTokens::resolve(theme_mode, window.appearance());

        // Single-layer translucent glass surface over OS Acrylic/Vibrancy backdrop (no double alpha)
        div()
            .id("snipark-preview-bubble")
            .track_focus(&self.focus_handle)
            .size_full()
            .flex()
            .flex_col()
            .rounded(px(8.0))
            .bg(theme.elevated_bg)
            .border_1()
            .border_color(theme.border)
            .text_color(theme.text_primary)
            .overflow_hidden()
            .on_action(cx.listener(Self::on_dismiss_action))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    window.focus(&this.focus_handle, cx);
                }),
            )
            // Subtle 1px top specular highlight typical of frosted glass cards
            .child(div().h(px(1.0)).w_full().bg(theme.glass_highlight))
            .child(render_preview_body(
                self.workspace.clone(),
                theme,
                locale,
                hide_preview,
                selected,
                translation_state,
                force_load_id,
                data_dir,
            ))
            .with_animation(
                "bubble-enter",
                Animation::new(Duration::from_millis(135)).with_easing(ease_out_quint()),
                |el, delta| el.opacity(0.2 + 0.8 * delta).mt(px((1.0 - delta) * 4.0)),
            )
    }
}

pub fn content_kind_icon(kind: ContentKind) -> Icon {
    match kind {
        ContentKind::Text => Icon::FileText,
        ContentKind::Code => Icon::Code,
        ContentKind::Link => Icon::Link,
        ContentKind::Image => Icon::Image,
        ContentKind::File => Icon::File,
    }
}

/// Reusable preview content renderer shared between the independent floating `PreviewBubbleView`
/// and the narrow-screen `Embedded` fallback inside `MainPanelView`.
#[allow(clippy::too_many_arguments)]
pub fn render_preview_body(
    workspace: Entity<WorkspaceModel>,
    theme: ThemeTokens,
    locale: ResolvedLocale,
    hide_preview: bool,
    selected: Option<Entry>,
    translation_state: TranslationViewState,
    force_load_id: Option<snipark_domain::EntryId>,
    data_dir: std::path::PathBuf,
) -> AnyElement {
    let Some(entry) = selected else {
        return div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.0))
            .p(px(16.0))
            .child(
                div()
                    .size(px(32.0))
                    .rounded_full()
                    .bg(theme.chip_bg)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(Icon::Clipboard, 15.0, theme.text_tertiary)),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme.text_tertiary)
                    .child(t(locale, TextKey::EmptyHistoryTitle)),
            )
            .into_any_element();
    };

    if hide_preview {
        return div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.0))
            .p(px(16.0))
            .child(
                div()
                    .size(px(32.0))
                    .rounded_full()
                    .bg(theme.chip_bg)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(Icon::Eye, 15.0, theme.text_tertiary)),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme.text_secondary)
                    .child(t(locale, TextKey::PreviewHiddenNotice)),
            )
            .into_any_element();
    }

    let source_occ = entry.latest_occurrence();
    let (app_key, app_name) = source_occ
        .and_then(|o| o.app.as_ref())
        .map(|a| (a.app_key.clone(), a.display_name.clone()))
        .unwrap_or_else(|| {
            (
                "unknown".to_string(),
                t(locale, TextKey::SourceUnknown).to_string(),
            )
        });
    let is_inferred = source_occ.is_some_and(|o| o.confidence == SourceConfidence::Inferred);
    let (tile_bg, tile_fg, tile_border) = theme.app_tile_style(&app_key, entry.kind);
    let rel_time = format_relative_time(entry.last_copied_at, locale);
    let show_footer = entry.kind != ContentKind::Text
        || entry.char_count > 80
        || entry.line_count > 2
        || !matches!(translation_state, TranslationViewState::Idle);

    let ws_copy = workspace.clone();
    let header = div()
        .h(px(32.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .px(px(10.0))
        .border_b_1()
        .border_color(theme.divider)
        .child(
            div()
                .flex_1()
                .flex()
                .items_center()
                .gap(px(6.0))
                .min_w_0()
                .child(
                    div()
                        .flex_shrink_0()
                        .size(px(18.0))
                        .rounded(px(5.0))
                        .bg(tile_bg)
                        .border_1()
                        .border_color(tile_border)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon(content_kind_icon(entry.kind), 10.5, tile_fg)),
                )
                .child(
                    div()
                        .min_w_0()
                        .text_size(px(11.5))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.text_primary)
                        .truncate()
                        .child(app_name),
                )
                .when(is_inferred, |el| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .px(px(4.0))
                            .py(px(1.0))
                            .rounded(px(RADIUS_CHIP))
                            .bg(theme.warning_soft)
                            .text_size(px(9.5))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.warning)
                            .child(t(locale, TextKey::SourceInferredTag)),
                    )
                })
                .when(entry.is_sensitive, |el| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(3.0))
                            .px(px(4.0))
                            .py(px(1.0))
                            .rounded(px(RADIUS_CHIP))
                            .bg(theme.warning_soft)
                            .text_size(px(9.5))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.warning)
                            .child(icon(Icon::ShieldAlert, 9.5, theme.warning))
                            .child(t(locale, TextKey::BadgeSensitive)),
                    )
                }),
        )
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(6.0))
                .when(!show_footer, |el| {
                    el.child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.text_tertiary)
                            .child(rel_time.clone()),
                    )
                })
                .child(
                    div()
                        .id("preview-copy-btn")
                        .cursor_pointer()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .h(px(22.0))
                        .px(px(7.0))
                        .rounded(px(RADIUS_CHIP))
                        .bg(theme.chip_bg)
                        .border_1()
                        .border_color(theme.divider)
                        .hover(|s| s.bg(theme.row_hover_bg).border_color(theme.border))
                        .text_size(px(10.5))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme.text_secondary)
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            ws_copy.update(cx, |ws, cx| {
                                ws.execute_paste_or_copy(false, false, true, Some(window), cx);
                            });
                        })
                        .child(icon(Icon::Copy, 10.5, theme.text_secondary))
                        .child(t(locale, TextKey::CmdCopy)),
                ),
        );

    let main_content: AnyElement = match translation_state {
        TranslationViewState::NeedsConsent { endpoint } => {
            let ws_ok = workspace.clone();
            let ws_cancel = workspace.clone();
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(12.0))
                .p(px(14.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .size(px(26.0))
                                .rounded(px(RADIUS_ROW))
                                .bg(theme.accent_soft)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(icon(Icon::Globe, 14.0, theme.accent)),
                        )
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.text_primary)
                                .child(t(locale, TextKey::PreviewTranslateConsentTitle)),
                        ),
                )
                .child(
                    div()
                        .p(px(10.0))
                        .rounded(px(RADIUS_ROW))
                        .bg(theme.input_bg)
                        .border_1()
                        .border_color(theme.divider)
                        .text_size(px(12.0))
                        .line_height(px(18.0))
                        .text_color(theme.text_secondary)
                        .child(t_args(
                            locale,
                            TextKey::PreviewTranslateConsentBody,
                            &[("endpoint", &endpoint)],
                        )),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(action_button(
                            "consent-accept",
                            t(locale, TextKey::PreviewTranslateConsentAccept),
                            true,
                            false,
                            theme,
                            move |cx| {
                                ws_ok.update(cx, |ws, cx| {
                                    ws.accept_translation_consent_and_run(cx);
                                });
                            },
                        ))
                        .child(action_button(
                            "consent-cancel",
                            t(locale, TextKey::PreviewCancel),
                            false,
                            false,
                            theme,
                            move |cx| {
                                ws_cancel.update(cx, |ws, cx| {
                                    ws.return_translation_to_original(cx);
                                });
                            },
                        )),
                )
                .into_any_element()
        }
        TranslationViewState::NeedsSensitiveConfirm => {
            let ws_send = workspace.clone();
            let ws_cancel = workspace.clone();
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(12.0))
                .p(px(14.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .px(px(10.0))
                        .py(px(8.0))
                        .rounded(px(RADIUS_ROW))
                        .bg(theme.warning_soft)
                        .border_1()
                        .border_color(theme.warning.opacity(0.25))
                        .child(icon(Icon::ShieldAlert, 15.0, theme.warning))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .text_size(px(12.5))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.warning)
                                .child(t(locale, TextKey::PreviewTranslateSensitiveTitle)),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .text_size(px(12.0))
                        .line_height(px(18.0))
                        .text_color(theme.text_secondary)
                        .child(t(locale, TextKey::PreviewTranslateSensitiveBody)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(action_button(
                            "sensitive-confirm-send",
                            t(locale, TextKey::PreviewTranslateSensitiveConfirm),
                            false,
                            true,
                            theme,
                            move |cx| {
                                ws_send.update(cx, |ws, cx| {
                                    ws.trigger_translation(true, cx);
                                });
                            },
                        ))
                        .child(action_button(
                            "sensitive-confirm-cancel",
                            t(locale, TextKey::PreviewCancel),
                            false,
                            false,
                            theme,
                            move |cx| {
                                ws_cancel.update(cx, |ws, cx| {
                                    ws.return_translation_to_original(cx);
                                });
                            },
                        )),
                )
                .into_any_element()
        }
        TranslationViewState::Loading {
            target_lang_code, ..
        } => {
            let ws_cancel = workspace.clone();
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.0))
                .p(px(16.0))
                .child(
                    div()
                        .size(px(32.0))
                        .rounded_full()
                        .bg(theme.accent_soft)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon(Icon::Sparkles, 15.0, theme.accent)),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme.text_primary)
                        .child(t_args(
                            locale,
                            TextKey::PreviewTranslating,
                            &[("lang", &target_lang_code)],
                        )),
                )
                .child(action_button(
                    "translate-cancel-btn",
                    t(locale, TextKey::PreviewCancel),
                    false,
                    false,
                    theme,
                    move |cx| {
                        ws_cancel.update(cx, |ws, cx| {
                            ws.return_translation_to_original(cx);
                        });
                    },
                ))
                .into_any_element()
        }
        TranslationViewState::Translated {
            text,
            target_lang_code,
        } => {
            let ws_orig = workspace.clone();
            let ws_paste = workspace.clone();
            div()
                .flex_1()
                .flex()
                .flex_col()
                .min_h_0()
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .px(px(10.0))
                        .py(px(6.0))
                        .bg(theme.success_soft)
                        .border_b_1()
                        .border_color(theme.success.opacity(0.20))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .min_w_0()
                                .text_size(px(11.0))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.success)
                                .child(icon(Icon::Sparkles, 11.5, theme.success))
                                .child(div().truncate().child(t_args(
                                    locale,
                                    TextKey::PreviewTranslatedTab,
                                    &[("lang", &target_lang_code)],
                                ))),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .id("btn-paste-translated")
                                        .cursor_pointer()
                                        .px(px(8.0))
                                        .py(px(3.0))
                                        .rounded(px(RADIUS_CHIP))
                                        .bg(theme.accent)
                                        .text_size(px(11.0))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(theme.text_on_accent)
                                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                            ws_paste.update(cx, |ws, cx| {
                                                ws.execute_paste_or_copy(
                                                    true,
                                                    true,
                                                    false,
                                                    Some(window),
                                                    cx,
                                                );
                                            });
                                        })
                                        .child(t(locale, TextKey::CmdPaste)),
                                )
                                .child(
                                    div()
                                        .id("btn-back-original")
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .gap(px(3.0))
                                        .px(px(7.0))
                                        .py(px(3.0))
                                        .rounded(px(RADIUS_CHIP))
                                        .bg(theme.panel_bg)
                                        .border_1()
                                        .border_color(theme.border)
                                        .hover(|s| s.bg(theme.row_hover_bg))
                                        .text_size(px(11.0))
                                        .text_color(theme.text_secondary)
                                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                            ws_orig.update(cx, |ws, cx| {
                                                ws.return_translation_to_original(cx);
                                            });
                                        })
                                        .child(icon(Icon::ArrowLeft, 10.5, theme.text_secondary))
                                        .child(t(locale, TextKey::PreviewOriginalTab)),
                                ),
                        ),
                )
                .child(
                    div()
                        .id("translated-scroll")
                        .flex_1()
                        .min_w_0()
                        .w_full()
                        .overflow_y_scroll()
                        .p(px(12.0))
                        .text_size(px(13.0))
                        .line_height(px(20.0))
                        .text_color(theme.text_primary)
                        .child(text),
                )
                .into_any_element()
        }
        TranslationViewState::Error { message, retryable } => {
            let ws_retry = workspace.clone();
            let ws_orig = workspace.clone();
            let ws_cfg = workspace.clone();
            let needs_cfg = message == t(locale, TextKey::PreviewTranslateNotConfigured);
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(12.0))
                .p(px(12.0))
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(8.0))
                        .p(px(10.0))
                        .rounded(px(RADIUS_ROW))
                        .bg(theme.danger_soft)
                        .border_1()
                        .border_color(theme.danger.opacity(0.25))
                        .child(div().pt(px(1.5)).child(icon(
                            Icon::AlertTriangle,
                            14.0,
                            theme.danger,
                        )))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .w_full()
                                .text_size(px(12.0))
                                .line_height(px(18.0))
                                .text_color(theme.danger)
                                .child(message),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(8.0))
                        .when(needs_cfg, |el| {
                            el.child(action_button(
                                "btn-open-translate-settings",
                                t(locale, TextKey::PreviewTranslateOpenSettings),
                                true,
                                false,
                                theme,
                                move |cx| open_settings_window(ws_cfg.clone(), cx),
                            ))
                        })
                        .when(retryable, |el| {
                            el.child(action_button(
                                "btn-retry-translate",
                                t(locale, TextKey::PreviewTranslateRetry),
                                true,
                                false,
                                theme,
                                move |cx| {
                                    ws_retry.update(cx, |ws, cx| {
                                        ws.trigger_translation(false, cx);
                                    });
                                },
                            ))
                        })
                        .child(action_button(
                            "btn-err-original",
                            t(locale, TextKey::PreviewOriginalTab),
                            false,
                            false,
                            theme,
                            move |cx| {
                                ws_orig.update(cx, |ws, cx| {
                                    ws.return_translation_to_original(cx);
                                });
                            },
                        )),
                )
                .into_any_element()
        }
        TranslationViewState::Idle => render_original_entry_content(
            &entry,
            workspace,
            theme,
            locale,
            force_load_id,
            &data_dir,
        ),
    };

    let footer_meta = format_entry_meta(&entry, locale);
    let footer = div()
        .h(px(24.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .px(px(10.0))
        .border_t_1()
        .border_color(theme.divider)
        .text_size(px(10.5))
        .text_color(theme.text_tertiary)
        .child(div().min_w_0().truncate().child(footer_meta))
        .child(div().flex_shrink_0().child(rel_time));

    div()
        .flex_1()
        .flex()
        .flex_col()
        .min_h_0()
        .child(header)
        .child(main_content)
        .when(show_footer, |el| el.child(footer))
        .into_any_element()
}

fn action_button(
    id: &'static str,
    label: &'static str,
    primary: bool,
    danger: bool,
    theme: ThemeTokens,
    on_click: impl Fn(&mut gpui::App) + 'static,
) -> AnyElement {
    let (bg, fg, border) = if danger {
        (theme.danger, theme.text_on_accent, theme.danger)
    } else if primary {
        (theme.accent, theme.text_on_accent, theme.accent)
    } else {
        (theme.chip_bg, theme.text_secondary, theme.border)
    };
    div()
        .id(id)
        .cursor_pointer()
        .px(px(10.0))
        .py(px(5.0))
        .rounded(px(RADIUS_ROW))
        .bg(bg)
        .border_1()
        .border_color(border)
        .hover(|s| {
            if primary || danger {
                s.opacity(0.92)
            } else {
                s.bg(theme.row_hover_bg)
            }
        })
        .text_size(px(12.0))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(fg)
        .on_mouse_down(MouseButton::Left, move |_, _, cx| on_click(cx))
        .child(label)
        .into_any_element()
}

fn render_original_entry_content(
    entry: &Entry,
    workspace: Entity<WorkspaceModel>,
    theme: ThemeTokens,
    locale: ResolvedLocale,
    force_load_id: Option<snipark_domain::EntryId>,
    data_dir: &Path,
) -> AnyElement {
    match entry.kind {
        ContentKind::Image => {
            if let Some(att) = entry.image_attachment() {
                let over_budget = att.byte_size > AUTO_DECODE_IMAGE_BUDGET_BYTES
                    && force_load_id.as_ref() != Some(&entry.id);
                if over_budget {
                    let size_label = format_bytes(att.byte_size);
                    let id = entry.id.clone();
                    return div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(12.0))
                        .p(px(20.0))
                        .child(
                            div()
                                .size(px(36.0))
                                .rounded_full()
                                .bg(theme.chip_bg)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(icon(Icon::Image, 16.0, theme.text_secondary)),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(theme.text_secondary)
                                .child(t_args(
                                    locale,
                                    TextKey::PreviewImageBudgetExceeded,
                                    &[("size", &size_label)],
                                )),
                        )
                        .child(action_button(
                            "btn-force-load-img",
                            t(locale, TextKey::PreviewImageLoadAnyway),
                            true,
                            false,
                            theme,
                            move |cx| {
                                workspace.update(cx, |ws, cx| {
                                    ws.force_load_large_image_id = Some(id.clone());
                                    cx.notify();
                                });
                            },
                        ))
                        .into_any_element();
                }

                let full_path = data_dir.join("attachments").join(&att.rel_path);
                return div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(12.0))
                    .overflow_hidden()
                    .child(
                        div()
                            .p(px(4.0))
                            .rounded(px(8.0))
                            .bg(theme.input_bg)
                            .border_1()
                            .border_color(theme.image_outline)
                            .overflow_hidden()
                            .child(
                                img(full_path)
                                    .max_w_full()
                                    .max_h(px(236.0))
                                    .object_fit(ObjectFit::Contain)
                                    .rounded(px(5.0)),
                            ),
                    )
                    .into_any_element();
            }
            div().flex_1().into_any_element()
        }
        ContentKind::File => {
            let files = entry.file_refs().unwrap_or(&[]);
            div()
                .id("preview-file-list")
                .flex_1()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .p(px(12.0))
                .children(files.iter().map(|f| {
                    let exists = Path::new(&f.path).exists();
                    let status = if exists {
                        t(locale, TextKey::PreviewFileAvailable)
                    } else {
                        t(locale, TextKey::PreviewFileMissing)
                    };
                    let status_color = if exists { theme.success } else { theme.danger };
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .p(px(10.0))
                        .rounded(px(RADIUS_ROW))
                        .bg(theme.input_bg)
                        .border_1()
                        .border_color(theme.divider)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .min_w_0()
                                        .child(icon(Icon::File, 13.0, theme.text_secondary))
                                        .child(
                                            div()
                                                .text_size(px(12.5))
                                                .font_weight(gpui::FontWeight::MEDIUM)
                                                .text_color(theme.text_primary)
                                                .truncate()
                                                .child(f.name.clone()),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0))
                                        .child(div().size(px(5.0)).rounded_full().bg(status_color))
                                        .child(
                                            div()
                                                .text_size(px(10.5))
                                                .text_color(status_color)
                                                .child(status),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .w_full()
                                .truncate()
                                .font_family("monospace")
                                .text_size(px(11.0))
                                .text_color(theme.text_tertiary)
                                .child(f.path.clone()),
                        )
                }))
                .into_any_element()
        }
        ContentKind::Code => {
            let raw = entry.plain_text().unwrap_or(&entry.summary).to_string();
            let clipped: String = raw.chars().take(12_000).collect();
            div()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .p(px(8.0))
                .flex()
                .flex_col()
                .child(
                    div()
                        .id("preview-code-scroll")
                        .flex_1()
                        .min_w_0()
                        .w_full()
                        .overflow_y_scroll()
                        .p(px(10.0))
                        .rounded(px(RADIUS_ROW))
                        .bg(theme.code_bg)
                        .border_1()
                        .border_color(theme.divider)
                        .font_family("monospace")
                        .text_size(px(12.0))
                        .line_height(px(18.5))
                        .text_color(theme.text_primary)
                        .child(clipped),
                )
                .into_any_element()
        }
        ContentKind::Link => {
            let raw = entry.plain_text().unwrap_or(&entry.summary).to_string();
            let clipped: String = raw.chars().take(12_000).collect();
            div()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .p(px(10.0))
                .flex()
                .flex_col()
                .child(
                    div()
                        .id("preview-link-scroll")
                        .flex_1()
                        .min_w_0()
                        .w_full()
                        .overflow_y_scroll()
                        .p(px(10.0))
                        .rounded(px(RADIUS_ROW))
                        .bg(theme.code_bg)
                        .border_1()
                        .border_color(theme.divider)
                        .font_family("monospace")
                        .text_size(px(12.0))
                        .line_height(px(18.5))
                        .text_color(theme.accent)
                        .child(clipped),
                )
                .into_any_element()
        }
        ContentKind::Text => {
            let raw = entry.plain_text().unwrap_or(&entry.summary).to_string();
            let clipped: String = raw.chars().take(12_000).collect();
            div()
                .id("preview-text-scroll")
                .flex_1()
                .min_w_0()
                .w_full()
                .overflow_y_scroll()
                .p(px(12.0))
                .text_size(px(13.0))
                .line_height(px(20.0))
                .text_color(theme.text_primary)
                .child(clipped)
                .into_any_element()
        }
    }
}

pub fn format_entry_meta(entry: &Entry, locale: ResolvedLocale) -> String {
    match entry.kind {
        ContentKind::Image => {
            if let Some(att) = entry.image_attachment() {
                t_args(
                    locale,
                    TextKey::MetaImageDims,
                    &[
                        ("width", &att.width.to_string()),
                        ("height", &att.height.to_string()),
                        ("size", &format_bytes(att.byte_size)),
                    ],
                )
            } else {
                format_bytes(entry.byte_size)
            }
        }
        ContentKind::File => {
            let count = entry.file_refs().map(|f| f.len()).unwrap_or(0);
            t_args(
                locale,
                TextKey::MetaFilesCount,
                &[("count", &count.to_string())],
            )
        }
        _ => t_args(
            locale,
            TextKey::MetaCharsLines,
            &[
                ("chars", &entry.char_count.to_string()),
                ("lines", &entry.line_count.to_string()),
            ],
        ),
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    if bytes as f64 >= MIB {
        format!("{:.1} MiB", bytes as f64 / MIB)
    } else if bytes as f64 >= KIB {
        format!("{:.1} KiB", bytes as f64 / KIB)
    } else {
        format!("{bytes} B")
    }
}

pub fn format_relative_time(ts: DateTime<Utc>, locale: ResolvedLocale) -> String {
    let secs = (Utc::now() - ts).num_seconds().max(0);
    if secs < 60 {
        t(locale, TextKey::TimeJustNow).to_string()
    } else if secs < 3600 {
        t_args(
            locale,
            TextKey::TimeMinutesAgo,
            &[("n", &(secs / 60).to_string())],
        )
    } else if secs < 86_400 {
        t_args(
            locale,
            TextKey::TimeHoursAgo,
            &[("n", &(secs / 3600).to_string())],
        )
    } else {
        t_args(
            locale,
            TextKey::TimeDaysAgo,
            &[("n", &(secs / 86_400).to_string())],
        )
    }
}
