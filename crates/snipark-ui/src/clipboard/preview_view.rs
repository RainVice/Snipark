use std::path::Path;
use std::time::Duration;

use chrono::{DateTime, Utc};
use gpui::{
    Animation, AnimationExt, AnyElement, Context, Entity, FocusHandle, Focusable, KeyDownEvent,
    MouseButton, ObjectFit, Subscription, Window, div, img, prelude::*, px, sampled_easing,
};

use snipark_application::TranslationViewState;
use snipark_domain::{ContentKind, Entry, GlassEngine, PlacementSide, ResolvedLocale};
use snipark_i18n::{TextKey, t, t_args};

use crate::clipboard::workspace::{
    BubbleAnimPhase, WorkspaceModel, close_panel_and_preview_from, schedule_dual_window_blur_check,
    spawn_idle_memory_trim,
};
use crate::shared::config_store::DismissPanel;
use crate::shared::event_wake::{drop_render_image, format_bytes, keystroke_to_chord};
use crate::shared::icons::{Icon, icon};
use crate::shared::liquid_glass::{GLASS_SHADOW_PAD, SPRING_BUBBLE_ENTER, SPRING_SOLID_SNAP};
use crate::shared::rich_text::parse_rich_entry;
use crate::shared::theme::{RADIUS_BUBBLE, RADIUS_CHIP, RADIUS_ROW, ThemeTokens};

const AUTO_DECODE_IMAGE_BUDGET_BYTES: u64 = 8 * 1024 * 1024;

/// Pure content-only borderless Liquid Glass side preview bubble.
/// Zero header bar, zero copy button, zero bottom metadata bar, zero white borders.
/// Supports rich styled HTML/RTF text, IDE syntax-highlighted code, tight aspect-ratio images,
/// and two-phase Close (80ms retract) -> Open (bouncy spring pop-in + fresh desktop refraction).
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
        window.on_window_should_close(cx, move |window, cx| {
            ws_close.update(cx, |ws, cx| {
                ws.preview_window = None;
                ws.preview_native_token = None;
                ws.preview_active = false;
                ws.opening_preview = false;
                ws.bubble_bounds = None;
                ws.bubble_backdrop = None;
                drop_render_image(&mut ws.bubble_glass_image, Some(window), cx);
                ws.sync_window_open_flag();
            });
            true
        });

        // Do NOT call `window.focus` here: PreviewBubble is non-activating (`WS_EX_NOACTIVATE`)
        // so opening/switching bubbles never steals focus from MainPanelView or perturbs Z-order.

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
            let trim_gen = self.workspace.update(cx, |ws, cx| {
                close_panel_and_preview_from(ws, Some(window), true, cx);
                ws.bump_idle_trim_generation()
            });
            spawn_idle_memory_trim(self.workspace.clone(), trim_gen, cx);
        }
    }

    fn on_dismiss_action(&mut self, _: &DismissPanel, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss(window, cx);
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let ks = &event.keystroke;
        if ks.key == "escape" {
            self.dismiss(window, cx);
            cx.stop_propagation();
            return;
        }

        let chord_lookup = keystroke_to_chord(ks);
        let matched = self.workspace.read(cx).keybindings.match_command(
            snipark_domain::BindingScope::Panel,
            chord_lookup.modifiers,
            &chord_lookup.key,
        );

        match matched {
            Some(snipark_domain::CommandId::PasteSelected) => {
                self.workspace.update(cx, |ws, cx| {
                    ws.execute_paste_or_copy(false, true, false, Some(window), cx);
                });
                cx.stop_propagation();
            }
            Some(snipark_domain::CommandId::PastePlainText) => {
                self.workspace.update(cx, |ws, cx| {
                    ws.execute_paste_or_copy(true, true, false, Some(window), cx);
                });
                cx.stop_propagation();
            }
            Some(snipark_domain::CommandId::PasteKeepOpen) => {
                self.workspace.update(cx, |ws, cx| {
                    ws.execute_paste_or_copy(false, true, true, Some(window), cx);
                });
                cx.stop_propagation();
            }
            Some(snipark_domain::CommandId::CopySelected) => {
                self.workspace.update(cx, |ws, cx| {
                    ws.execute_paste_or_copy(false, false, true, Some(window), cx);
                });
                cx.stop_propagation();
            }
            Some(snipark_domain::CommandId::TranslateToggle) => {
                self.workspace.update(cx, |ws, cx| {
                    ws.trigger_translation(false, cx);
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
            resolved_dark,
            glass_engine,
            glass_image,
            locale,
            hide_preview,
            displayed,
            translation_state,
            force_load_id,
            data_dir,
            anim_phase,
            transition_epoch,
            preview_side,
        ) = {
            let ws = self.workspace.read(cx);
            let dark = if ws.has_panel_backdrop() || ws.bubble_backdrop.is_some() {
                ws.resolved_dark
            } else {
                ThemeTokens::is_dark_mode(ws.settings.theme, window.appearance())
            };
            (
                dark,
                ws.settings.glass.engine,
                ws.bubble_glass_image.clone(),
                ws.locale,
                ws.settings.privacy.hide_preview_content,
                ws.displayed_bubble_entry().cloned(),
                ws.translation.state().clone(),
                ws.force_load_large_image_id.clone(),
                ws.data_dir.clone(),
                ws.bubble_anim_phase,
                ws.bubble_transition_epoch,
                ws.preview_side,
            )
        };

        let theme = if resolved_dark {
            ThemeTokens::dark()
        } else {
            ThemeTokens::light()
        };
        let has_optical_backing =
            glass_image.is_some() || snipark_platform::has_native_liquid_glass();
        let surface_bg = theme.floating_surface_bg(glass_engine, has_optical_backing);
        let slide_dir = if preview_side == PlacementSide::Left {
            1.0
        } else {
            -1.0
        };

        let is_solid = glass_engine == GlassEngine::Solid;
        let card = div()
            .id("snipark-preview-bubble")
            .track_focus(&self.focus_handle)
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .rounded(px(RADIUS_BUBBLE))
            .bg(surface_bg)
            .when(is_solid, |el| {
                el.border_1()
                    .border_color(theme.border)
                    .shadow(theme.popover_shadow())
            })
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
            .child(render_preview_body(
                self.workspace.clone(),
                theme,
                locale,
                hide_preview,
                displayed,
                translation_state,
                force_load_id,
                data_dir,
            ));

        // Wrap optical glass texture + content card together inside a relative box whose insets
        // spring dynamically so the refracted glass bevel blooms crisply from the panel edge.
        let glass_shell = div()
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .when_some(glass_image, |el, img_arc| {
                el.child(
                    div()
                        .absolute()
                        .top(px(-GLASS_SHADOW_PAD))
                        .bottom(px(-GLASS_SHADOW_PAD))
                        .left(px(-GLASS_SHADOW_PAD))
                        .right(px(-GLASS_SHADOW_PAD))
                        .child(img(img_arc).size_full().object_fit(ObjectFit::Fill)),
                )
            })
            .child(card);

        let root = div().relative().size_full().child(glass_shell);

        if anim_phase == BubbleAnimPhase::Closing {
            root.with_animation(
                ("bubble-close", transition_epoch),
                Animation::new(Duration::from_millis(55)),
                move |el, delta| {
                    let ease = delta * delta;
                    let pad_x = GLASS_SHADOW_PAD + ease * 10.0;
                    let pad_y = GLASS_SHADOW_PAD + ease * 10.0;
                    let shift = slide_dir * 10.0 * ease;
                    el.opacity((1.0 - ease).max(0.0))
                        .pl(px((pad_x + shift).max(2.0)))
                        .pr(px((pad_x - shift).max(2.0)))
                        .pt(px(pad_y))
                        .pb(px(pad_y))
                },
            )
            .into_any_element()
        } else {
            let spring_cfg = if is_solid {
                SPRING_SOLID_SNAP
            } else {
                SPRING_BUBBLE_ENTER
            };
            let (dur, easing) = sampled_easing(spring_cfg, 0.008);
            let stretch_x = if is_solid { 8.0 } else { 18.0 };
            let stretch_y = if is_solid { 10.0 } else { 20.0 };
            let min_pad = (GLASS_SHADOW_PAD * 0.25).max(0.0);

            // Bloom outward directly from the panel-facing edge (left edge when bubble sits on right,
            // right edge when bubble sits on left) for natural Liquid Glass continuity.
            let anchor_x = if preview_side == PlacementSide::Left {
                1.0f32
            } else {
                0.0f32
            };

            root.with_animation(
                ("bubble-open", transition_epoch),
                Animation::new(dur).with_easing(easing),
                move |el, delta| {
                    let remain = 1.0 - delta;
                    let pl = (GLASS_SHADOW_PAD + remain * anchor_x * stretch_x * 2.0).max(min_pad);
                    let pr = (GLASS_SHADOW_PAD + remain * (1.0 - anchor_x) * stretch_x * 2.0)
                        .max(min_pad);
                    let py = (GLASS_SHADOW_PAD + remain * stretch_y).max(min_pad);
                    el.opacity((delta * 1.65).clamp(0.0, 1.0))
                        .pl(px(pl))
                        .pr(px(pr))
                        .pt(px(py))
                        .pb(px(py))
                },
            )
            .into_any_element()
        }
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

/// Pure content-only preview body shared between the floating Liquid Glass bubble and the
/// narrow-screen `Embedded` fallback inside `MainPanelView`.
/// Contains ZERO header bar, ZERO copy button, and ZERO metadata footer.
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
        return div().flex_1().into_any_element();
    };

    if hide_preview {
        return div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.0))
            .p(px(14.0))
            .child(
                div()
                    .size(px(30.0))
                    .rounded_full()
                    .bg(theme.chip_bg)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(Icon::Eye, 14.0, theme.text_secondary)),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme.text_secondary)
                    .child(t(locale, TextKey::PreviewHiddenNotice)),
            )
            .into_any_element();
    }

    match translation_state {
        TranslationViewState::NeedsConsent { endpoint } => {
            let ws_ok = workspace.clone();
            let ws_cancel = workspace.clone();
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .p(px(14.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(icon(Icon::Globe, 14.0, theme.accent))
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
                        .p(px(9.0))
                        .rounded(px(RADIUS_ROW))
                        .bg(theme.input_bg)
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
                .gap(px(10.0))
                .p(px(14.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(RADIUS_ROW))
                        .bg(theme.warning_soft)
                        .child(icon(Icon::ShieldAlert, 14.0, theme.warning))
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
                .gap(px(8.0))
                .p(px(14.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .text_size(px(12.5))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme.text_primary)
                        .child(icon(Icon::Sparkles, 14.0, theme.accent))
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
                        .px(px(12.0))
                        .pt(px(10.0))
                        .pb(px(4.0))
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
                                .gap(px(5.0))
                                .child(
                                    div()
                                        .id("btn-paste-translated")
                                        .cursor_pointer()
                                        .px(px(8.0))
                                        .py(px(2.5))
                                        .rounded_full()
                                        .bg(theme.accent)
                                        .text_size(px(10.5))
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
                                        .py(px(2.5))
                                        .rounded_full()
                                        .bg(theme.chip_bg)
                                        .hover(|s| s.bg(theme.row_hover_bg))
                                        .text_size(px(10.5))
                                        .text_color(theme.text_secondary)
                                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                            ws_orig.update(cx, |ws, cx| {
                                                ws.return_translation_to_original(cx);
                                            });
                                        })
                                        .child(icon(Icon::ArrowLeft, 10.0, theme.text_secondary))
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
                        .px(px(14.0))
                        .pb(px(12.0))
                        .pt(px(4.0))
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
                .p(px(14.0))
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(8.0))
                        .p(px(10.0))
                        .rounded(px(RADIUS_ROW))
                        .bg(theme.danger_soft)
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
                                move |cx| {
                                    crate::clipboard::workspace::request_open_settings(&ws_cfg, cx);
                                },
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
    }
}

fn action_button(
    id: &'static str,
    label: &'static str,
    primary: bool,
    danger: bool,
    theme: ThemeTokens,
    on_click: impl Fn(&mut gpui::App) + 'static,
) -> AnyElement {
    let (bg, fg) = if danger {
        (theme.danger, theme.text_on_accent)
    } else if primary {
        (theme.accent, theme.text_on_accent)
    } else {
        (theme.chip_bg, theme.text_primary)
    };
    div()
        .id(id)
        .cursor_pointer()
        .px(px(10.0))
        .py(px(5.0))
        .rounded(px(RADIUS_CHIP))
        .bg(bg)
        .hover(|s| s.opacity(0.88))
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
                let ocr_preview = entry
                    .ocr_text
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                // Tight pure-content image frame: strictly bounded in both axes so large
                // screenshots (e.g. 802x602, 1080x2400) always scale cleanly to 100% visibility.
                let mut container = div()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .size_full()
                    .p(px(8.0))
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .overflow_hidden()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .overflow_hidden()
                            .child(
                                img(full_path)
                                    .size_full()
                                    .min_w_0()
                                    .min_h_0()
                                    .max_w_full()
                                    .max_h_full()
                                    .object_fit(ObjectFit::Contain)
                                    .rounded(px(11.0)),
                            ),
                    );
                if let Some(ocr_txt) = ocr_preview {
                    container = container.child(
                        div()
                            .id("preview-image-ocr-text")
                            .max_h(px(72.0))
                            .overflow_y_scroll()
                            .rounded(px(RADIUS_ROW))
                            .bg(theme.input_bg)
                            .px(px(8.0))
                            .py(px(5.0))
                            .text_size(px(11.5))
                            .text_color(theme.text_secondary)
                            .child(ocr_txt),
                    );
                }
                return container.into_any_element();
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
                .p(px(10.0))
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
                        .gap(px(3.0))
                        .px(px(10.0))
                        .py(px(8.0))
                        .rounded(px(RADIUS_ROW))
                        .bg(theme.input_bg)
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
            let styled = parse_rich_entry(entry.html(), entry.rtf(), theme.is_dark, theme.accent);
            let content: AnyElement = if let Some(rich) = styled {
                rich.into_styled_text().into_any_element()
            } else {
                let raw = entry.plain_text().unwrap_or(&entry.summary);
                let clipped: String = raw.chars().take(12_000).collect();
                div().child(clipped).into_any_element()
            };
            div()
                .id("preview-code-scroll")
                .flex_1()
                .min_h_0()
                .min_w_0()
                .w_full()
                .overflow_y_scroll()
                .px(px(14.0))
                .py(px(12.0))
                .font_family("monospace")
                .text_size(px(12.0))
                .line_height(px(19.0))
                .text_color(theme.text_primary)
                .child(content)
                .into_any_element()
        }
        ContentKind::Link => {
            let raw = entry.plain_text().unwrap_or(&entry.summary);
            let clipped: String = raw.chars().take(12_000).collect();
            div()
                .id("preview-link-scroll")
                .flex_1()
                .min_h_0()
                .min_w_0()
                .w_full()
                .overflow_y_scroll()
                .px(px(14.0))
                .py(px(12.0))
                .font_family("monospace")
                .text_size(px(12.0))
                .line_height(px(19.0))
                .text_color(theme.accent)
                .child(clipped)
                .into_any_element()
        }
        ContentKind::Text => {
            let styled = parse_rich_entry(entry.html(), entry.rtf(), theme.is_dark, theme.accent);
            let content: AnyElement = if let Some(rich) = styled {
                rich.into_styled_text().into_any_element()
            } else {
                let raw = entry.plain_text().unwrap_or(&entry.summary);
                let clipped: String = raw.chars().take(12_000).collect();
                div().child(clipped).into_any_element()
            };
            div()
                .id("preview-text-scroll")
                .flex_1()
                .min_h_0()
                .min_w_0()
                .w_full()
                .overflow_y_scroll()
                .px(px(14.0))
                .py(px(12.0))
                .text_size(px(13.0))
                .line_height(px(20.5))
                .text_color(theme.text_primary)
                .child(content)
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
