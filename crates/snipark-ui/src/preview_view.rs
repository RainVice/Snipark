use std::path::Path;

use chrono::{DateTime, Utc};
use gpui::{
    AnyElement, Context, Entity, FocusHandle, Focusable, KeyDownEvent, MouseButton, ObjectFit,
    Subscription, Window, div, img, prelude::*, px,
};

use snipark_application::TranslationViewState;
use snipark_domain::{ContentKind, Entry, ResolvedLocale, SourceConfidence};
use snipark_i18n::{TextKey, t, t_args};

use crate::theme::{RADIUS_CHIP, RADIUS_PANEL, RADIUS_ROW, ThemeTokens};
use crate::workspace::{
    WorkspaceModel, close_panel_and_preview, open_settings_window, schedule_dual_window_blur_check,
};

const AUTO_DECODE_IMAGE_BUDGET_BYTES: u64 = 8 * 1024 * 1024;

/// Independent borderless floating side preview window (`320px`, anchored to main panel).
/// Supports scrolling, copying, image decode budget guard, file status inspection, and
/// inline on-demand translation WITHOUT dismissing the sibling main panel (P08).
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
        let act_obs = cx.observe_window_activation(window, move |_, window, cx| {
            let active = window.is_window_active();
            ws_act.update(cx, |ws, _| {
                ws.preview_active = active;
            });
            if !active {
                schedule_dual_window_blur_check(ws_act.clone(), cx);
            }
        });

        let ws_close = workspace.clone();
        window.on_window_should_close(cx, move |_, cx| {
            ws_close.update(cx, |ws, _| {
                ws.preview_window = None;
                ws.preview_active = false;
            });
            true
        });

        Self {
            workspace,
            focus_handle,
            _subscriptions: vec![ws_obs, act_obs],
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let ks = &event.keystroke;
        let primary = if cfg!(target_os = "macos") {
            ks.modifiers.platform
        } else {
            ks.modifiers.control
        };

        match ks.key.as_str() {
            "escape" => {
                self.workspace.update(cx, |ws, cx| {
                    if !matches!(ws.translation.state(), TranslationViewState::Idle) {
                        ws.translation.return_to_original();
                        cx.notify();
                    } else {
                        close_panel_and_preview(ws, cx);
                    }
                });
            }
            "enter" => {
                let plain = ks.modifiers.shift;
                let keep = primary;
                self.workspace.update(cx, |ws, cx| {
                    ws.execute_paste_or_copy(plain, true, keep, cx);
                });
            }
            "t" if primary => {
                self.workspace.update(cx, |ws, cx| {
                    ws.trigger_translation(false, cx);
                });
            }
            "c" if primary => {
                self.workspace.update(cx, |ws, cx| {
                    ws.execute_paste_or_copy(false, false, true, cx);
                });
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

        div()
            .id("snipark-preview-bubble")
            .track_focus(&self.focus_handle)
            .size_full()
            .flex()
            .flex_col()
            .rounded(px(RADIUS_PANEL))
            .bg(theme.elevated_bg)
            .border_1()
            .border_color(theme.border)
            .text_color(theme.text_primary)
            .overflow_hidden()
            .on_key_down(cx.listener(Self::on_key_down))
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
            .items_center()
            .justify_center()
            .p(px(16.0))
            .text_size(px(12.0))
            .text_color(theme.text_tertiary)
            .child(t(locale, TextKey::EmptyHistoryTitle))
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
            .text_size(px(12.0))
            .text_color(theme.text_secondary)
            .child(t(locale, TextKey::PreviewHiddenNotice))
            .into_any_element();
    }

    let source_occ = entry.latest_occurrence();
    let app_name = source_occ
        .and_then(|o| o.app.as_ref().map(|a| a.display_name.clone()))
        .unwrap_or_else(|| t(locale, TextKey::SourceUnknown).to_string());
    let is_inferred = source_occ.is_some_and(|o| o.confidence == SourceConfidence::Inferred);

    let ws_copy = workspace.clone();
    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .px(px(12.0))
        .py(px(8.0))
        .border_b_1()
        .border_color(theme.divider)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .min_w_0()
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.text_primary)
                        .truncate()
                        .child(app_name),
                )
                .when(is_inferred, |el| {
                    el.child(
                        div()
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded(px(RADIUS_CHIP))
                            .bg(theme.warning_soft)
                            .text_size(px(10.0))
                            .text_color(theme.warning)
                            .child(t(locale, TextKey::SourceInferredTag)),
                    )
                })
                .when(entry.is_sensitive, |el| {
                    el.child(
                        div()
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded(px(RADIUS_CHIP))
                            .bg(theme.warning_soft)
                            .text_size(px(10.0))
                            .text_color(theme.warning)
                            .child(t(locale, TextKey::BadgeSensitive)),
                    )
                }),
        )
        .child(
            div()
                .id("preview-copy-btn")
                .cursor_pointer()
                .px(px(6.0))
                .py(px(2.0))
                .rounded(px(RADIUS_CHIP))
                .bg(theme.chip_bg)
                .hover(|s| s.bg(theme.row_hover_bg))
                .text_size(px(11.0))
                .text_color(theme.text_secondary)
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    ws_copy.update(cx, |ws, cx| {
                        ws.execute_paste_or_copy(false, false, true, cx);
                    });
                })
                .child(t(locale, TextKey::PreviewCopySelection)),
        );

    let main_content: AnyElement = match translation_state {
        TranslationViewState::NeedsConsent { endpoint } => {
            let ws_ok = workspace.clone();
            let ws_cancel = workspace.clone();
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .p(px(12.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.text_primary)
                        .child(t(locale, TextKey::PreviewTranslateConsentTitle)),
                )
                .child(
                    div()
                        .text_size(px(12.0))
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
                        .gap(px(8.0))
                        .pt(px(4.0))
                        .child(
                            div()
                                .id("consent-accept")
                                .cursor_pointer()
                                .px(px(10.0))
                                .py(px(5.0))
                                .rounded(px(RADIUS_ROW))
                                .bg(theme.accent)
                                .text_size(px(12.0))
                                .text_color(theme.text_on_accent)
                                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                    ws_ok.update(cx, |ws, cx| {
                                        ws.accept_translation_consent_and_run(cx);
                                    });
                                })
                                .child(t(locale, TextKey::PreviewTranslateConsentAccept)),
                        )
                        .child(
                            div()
                                .id("consent-cancel")
                                .cursor_pointer()
                                .px(px(10.0))
                                .py(px(5.0))
                                .rounded(px(RADIUS_ROW))
                                .bg(theme.chip_bg)
                                .text_size(px(12.0))
                                .text_color(theme.text_secondary)
                                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                    ws_cancel.update(cx, |ws, cx| {
                                        ws.translation.return_to_original();
                                        cx.notify();
                                    });
                                })
                                .child(t(locale, TextKey::PreviewCancel)),
                        ),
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
                .gap(px(10.0))
                .p(px(12.0))
                .child(
                    div()
                        .px(px(8.0))
                        .py(px(6.0))
                        .rounded(px(RADIUS_ROW))
                        .bg(theme.warning_soft)
                        .text_size(px(13.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.warning)
                        .child(t(locale, TextKey::PreviewTranslateSensitiveTitle)),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(theme.text_secondary)
                        .child(t(locale, TextKey::PreviewTranslateSensitiveBody)),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(8.0))
                        .pt(px(4.0))
                        .child(
                            div()
                                .id("sensitive-confirm-send")
                                .cursor_pointer()
                                .px(px(10.0))
                                .py(px(5.0))
                                .rounded(px(RADIUS_ROW))
                                .bg(theme.danger)
                                .text_size(px(12.0))
                                .text_color(theme.text_on_accent)
                                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                    ws_send.update(cx, |ws, cx| {
                                        ws.trigger_translation(true, cx);
                                    });
                                })
                                .child(t(locale, TextKey::PreviewTranslateSensitiveConfirm)),
                        )
                        .child(
                            div()
                                .id("sensitive-confirm-cancel")
                                .cursor_pointer()
                                .px(px(10.0))
                                .py(px(5.0))
                                .rounded(px(RADIUS_ROW))
                                .bg(theme.chip_bg)
                                .text_size(px(12.0))
                                .text_color(theme.text_secondary)
                                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                    ws_cancel.update(cx, |ws, cx| {
                                        ws.translation.return_to_original();
                                        cx.notify();
                                    });
                                })
                                .child(t(locale, TextKey::PreviewCancel)),
                        ),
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
                        .text_size(px(13.0))
                        .text_color(theme.accent)
                        .child(t_args(
                            locale,
                            TextKey::PreviewTranslating,
                            &[("lang", &target_lang_code)],
                        )),
                )
                .child(
                    div()
                        .id("translate-cancel-btn")
                        .cursor_pointer()
                        .px(px(10.0))
                        .py(px(4.0))
                        .rounded(px(RADIUS_ROW))
                        .bg(theme.chip_bg)
                        .text_size(px(12.0))
                        .text_color(theme.text_secondary)
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            ws_cancel.update(cx, |ws, cx| {
                                ws.translation.return_to_original();
                                cx.notify();
                            });
                        })
                        .child(t(locale, TextKey::PreviewCancel)),
                )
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
                        .flex()
                        .items_center()
                        .justify_between()
                        .px(px(12.0))
                        .py(px(6.0))
                        .bg(theme.success_soft)
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.success)
                                .child(t_args(
                                    locale,
                                    TextKey::PreviewTranslatedTab,
                                    &[("lang", &target_lang_code)],
                                )),
                        )
                        .child(
                            div()
                                .flex()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .id("btn-paste-translated")
                                        .cursor_pointer()
                                        .px(px(6.0))
                                        .py(px(2.0))
                                        .rounded(px(RADIUS_CHIP))
                                        .bg(theme.accent)
                                        .text_size(px(11.0))
                                        .text_color(theme.text_on_accent)
                                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                            ws_paste.update(cx, |ws, cx| {
                                                ws.execute_paste_or_copy(true, true, false, cx);
                                            });
                                        })
                                        .child(t(locale, TextKey::CmdPaste)),
                                )
                                .child(
                                    div()
                                        .id("btn-back-original")
                                        .cursor_pointer()
                                        .px(px(6.0))
                                        .py(px(2.0))
                                        .rounded(px(RADIUS_CHIP))
                                        .bg(theme.chip_bg)
                                        .text_size(px(11.0))
                                        .text_color(theme.text_secondary)
                                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                            ws_orig.update(cx, |ws, cx| {
                                                ws.translation.return_to_original();
                                                cx.notify();
                                            });
                                        })
                                        .child(t(locale, TextKey::PreviewOriginalTab)),
                                ),
                        ),
                )
                .child(
                    div()
                        .id("translated-scroll")
                        .flex_1()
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
                .gap(px(10.0))
                .p(px(12.0))
                .child(
                    div()
                        .p(px(10.0))
                        .rounded(px(RADIUS_ROW))
                        .bg(theme.danger_soft)
                        .text_size(px(12.0))
                        .text_color(theme.danger)
                        .child(message),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(8.0))
                        .when(needs_cfg, |el| {
                            el.child(
                                div()
                                    .id("btn-open-translate-settings")
                                    .cursor_pointer()
                                    .px(px(10.0))
                                    .py(px(5.0))
                                    .rounded(px(RADIUS_ROW))
                                    .bg(theme.accent)
                                    .text_size(px(12.0))
                                    .text_color(theme.text_on_accent)
                                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                        open_settings_window(ws_cfg.clone(), cx);
                                    })
                                    .child(t(locale, TextKey::PreviewTranslateOpenSettings)),
                            )
                        })
                        .when(retryable, |el| {
                            el.child(
                                div()
                                    .id("btn-retry-translate")
                                    .cursor_pointer()
                                    .px(px(10.0))
                                    .py(px(5.0))
                                    .rounded(px(RADIUS_ROW))
                                    .bg(theme.accent)
                                    .text_size(px(12.0))
                                    .text_color(theme.text_on_accent)
                                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                        ws_retry.update(cx, |ws, cx| {
                                            ws.trigger_translation(false, cx);
                                        });
                                    })
                                    .child(t(locale, TextKey::PreviewTranslateRetry)),
                            )
                        })
                        .child(
                            div()
                                .id("btn-err-original")
                                .cursor_pointer()
                                .px(px(10.0))
                                .py(px(5.0))
                                .rounded(px(RADIUS_ROW))
                                .bg(theme.chip_bg)
                                .text_size(px(12.0))
                                .text_color(theme.text_secondary)
                                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                    ws_orig.update(cx, |ws, cx| {
                                        ws.translation.return_to_original();
                                        cx.notify();
                                    });
                                })
                                .child(t(locale, TextKey::PreviewOriginalTab)),
                        ),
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
        .flex()
        .items_center()
        .justify_between()
        .px(px(12.0))
        .py(px(6.0))
        .border_t_1()
        .border_color(theme.divider)
        .text_size(px(11.0))
        .text_color(theme.text_tertiary)
        .child(footer_meta)
        .child(format_relative_time(entry.last_copied_at, locale));

    div()
        .flex_1()
        .flex()
        .flex_col()
        .min_h_0()
        .child(header)
        .child(main_content)
        .child(footer)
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
                        .gap(px(10.0))
                        .p(px(16.0))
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
                        .child(
                            div()
                                .id("btn-force-load-img")
                                .cursor_pointer()
                                .px(px(10.0))
                                .py(px(5.0))
                                .rounded(px(RADIUS_ROW))
                                .bg(theme.accent)
                                .text_size(px(12.0))
                                .text_color(theme.text_on_accent)
                                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                    workspace.update(cx, |ws, cx| {
                                        ws.force_load_large_image_id = Some(id.clone());
                                        cx.notify();
                                    });
                                })
                                .child(t(locale, TextKey::PreviewImageLoadAnyway)),
                        )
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
                        img(full_path)
                            .max_w_full()
                            .max_h(px(240.0))
                            .object_fit(ObjectFit::Contain)
                            .rounded(px(RADIUS_ROW)),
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
                .gap(px(6.0))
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
                        .gap(px(2.0))
                        .p(px(8.0))
                        .rounded(px(RADIUS_ROW))
                        .bg(theme.input_bg)
                        .border_1()
                        .border_color(theme.divider)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(theme.text_primary)
                                        .truncate()
                                        .child(f.name.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(px(10.0))
                                        .text_color(status_color)
                                        .child(status),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme.text_tertiary)
                                .child(f.path.clone()),
                        )
                }))
                .into_any_element()
        }
        ContentKind::Code | ContentKind::Link => {
            let raw = entry.plain_text().unwrap_or(&entry.summary).to_string();
            let clipped: String = raw.chars().take(12_000).collect();
            div()
                .id("preview-code-scroll")
                .flex_1()
                .overflow_y_scroll()
                .p(px(12.0))
                .bg(theme.input_bg)
                .font_family("monospace")
                .text_size(px(12.0))
                .line_height(px(18.0))
                .text_color(if entry.kind == ContentKind::Link {
                    theme.accent
                } else {
                    theme.text_primary
                })
                .child(clipped)
                .into_any_element()
        }
        ContentKind::Text => {
            let raw = entry.plain_text().unwrap_or(&entry.summary).to_string();
            let clipped: String = raw.chars().take(12_000).collect();
            div()
                .id("preview-text-scroll")
                .flex_1()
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
