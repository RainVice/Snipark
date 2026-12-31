use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use gpui::{
    Animation, AnimationExt, AnyElement, App, Context, Entity, FocusHandle, Focusable,
    KeyDownEvent, MouseButton, MouseMoveEvent, MouseUpEvent, ObjectFit, ScrollHandle, Subscription,
    Window, div, img, prelude::*, px, rgba, sampled_easing,
};
use snipark_application::TranslationViewState;
use snipark_domain::{
    CodeLanguage, ContentKind, Entry, EntryId, GlassEngine, GlassSettings, ParsedColor,
    PlacementSide, ResolvedLocale, TextTransform, TranslationTargetLanguage, detect_code_language,
    format_json_folded, parse_color, parse_structured_json, preview_unix_timestamp_hint,
    preview_url_decode_hint,
};
use snipark_i18n::{TextKey, t, t_args};

use crate::clipboard::workspace::{
    BubbleAnimPhase, JsonPreviewMode, WorkspaceModel, clear_bubble_state,
    close_panel_and_preview_from, match_panel_shortcut, request_open_ocr_window,
    request_open_settings_at, schedule_dual_window_blur_check, spawn_idle_memory_trim,
};
use crate::shared::config_store::{DismissPanel, SettingsTab};
use crate::shared::event_wake::{format_bytes, keystroke_to_chord};
use crate::shared::glass_controls::{SegmentedDragState, new_segmented_drag_state};
use crate::shared::icons::{Icon, icon};
use crate::shared::liquid_glass::{
    GLASS_SHADOW_PAD, SPRING_BUBBLE_ENTER, SPRING_SOLID_SNAP, motion_duration_ms, spring_for_motion,
};
use crate::shared::rich_text::{highlight_code_text, parse_rich_entry};
use crate::shared::theme::{
    RADIUS_BUBBLE, RADIUS_CHIP, RADIUS_IMAGE_INNER, RADIUS_ROW, ThemeTokens,
};
use crate::shared::translation::{
    SwitchProviderHandler, SwitchTargetLangHandler, SwitcherGlassContext, localized_lang_name,
    localized_provider_name, render_provider_switcher_bar, render_target_lang_switcher_bar,
};
use crate::shared::ui_kit::{
    SolidButtonTone, format_keycap_label, render_glass_backdrop_outset, simple_tooltip,
    solid_button, subtle_button,
};

const AUTO_DECODE_IMAGE_BUDGET_BYTES: u64 = 16 * 1024 * 1024;
const PREVIEW_CHAR_LIMIT: usize = 12_000;
const PAGE_SCROLL_STEP_PX: f32 = 180.0;

/// Pure content-only floating Liquid Glass side preview bubble (`D13 / D17 / G07`).
/// Supports full keyboard forwarding, cached file/image existence probes, M7 OCR actions, and
/// OS reduced-motion transitions.
pub struct PreviewBubbleView {
    workspace: Entity<WorkspaceModel>,
    focus_handle: FocusHandle,
    scroll_handle: ScrollHandle,
    cached_entry_key: Option<(EntryId, u64)>,
    cached_file_exists: Vec<bool>,
    cached_image_exists: Option<bool>,
    seg_drag: SegmentedDragState,
    _subscriptions: Vec<Subscription>,
}

impl PreviewBubbleView {
    pub fn new(
        workspace: Entity<WorkspaceModel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        let scroll_handle = ScrollHandle::new();
        let seg_drag = new_segmented_drag_state();

        let ws_obs = cx.observe(&workspace, |this, _, cx| {
            this.sync_fs_caches(cx);
            cx.notify();
        });

        let ws_act = workspace.clone();
        let drag_act = seg_drag.clone();
        let act_obs = cx.observe_window_activation(window, move |_, window, cx| {
            let active = window.is_window_active();
            if !active {
                drag_act.borrow_mut().cancel_and_release(Some(window), cx);
            }
            let ws_for_blur = ws_act.clone();
            ws_act.update(cx, |ws, _| {
                ws.preview_active = active;
            });
            if !active {
                schedule_dual_window_blur_check(ws_for_blur, cx);
            }
        });

        let ws_app = workspace.clone();
        let app_obs = cx.observe_window_appearance(window, move |_, window, cx| {
            let app = window.appearance();
            ws_app.update(cx, |ws, cx| {
                ws.sync_resolved_appearance(app, cx);
                cx.notify();
            });
        });

        let ws_close = workspace.clone();
        let drag_close = seg_drag.clone();
        let bubble_handle = window.window_handle();
        window.on_window_should_close(cx, move |window, cx| {
            drag_close.borrow_mut().cancel_and_release(Some(window), cx);
            let trim_gen = ws_close.update(cx, |ws, cx| {
                if ws.preview_window == Some(bubble_handle) {
                    let _ = clear_bubble_state(ws, Some(window), cx);
                    Some(ws.bump_idle_trim_generation())
                } else {
                    None
                }
            });
            if let Some(trim_gen_id) = trim_gen {
                spawn_idle_memory_trim(ws_close.clone(), trim_gen_id, cx);
            }
            true
        });

        // Do NOT call `window.focus` here: PreviewBubble is non-activating (`WS_EX_NOACTIVATE` /
        // `NonactivatingPanel`) so opening/switching bubbles never steals focus from MainPanelView.
        let mut view = Self {
            workspace,
            focus_handle,
            scroll_handle,
            cached_entry_key: None,
            cached_file_exists: Vec::new(),
            cached_image_exists: None,
            seg_drag,
            _subscriptions: vec![ws_obs, act_obs, app_obs],
        };
        view.sync_fs_caches(cx);
        view
    }

    /// Probes local file/image existence ONLY when the displayed entry identity or version changes,
    /// avoiding synchronous filesystem syscalls on every render frame.
    fn sync_fs_caches(&mut self, cx: &mut Context<Self>) {
        let (key, file_paths, image_path) = {
            let ws = self.workspace.read(cx);
            let Some(entry) = ws.displayed_bubble_entry() else {
                self.cached_entry_key = None;
                self.cached_file_exists.clear();
                self.cached_image_exists = None;
                return;
            };
            let key = (entry.id.clone(), entry.content_version);
            if self.cached_entry_key.as_ref() == Some(&key) {
                return;
            }
            let files: Vec<String> = entry
                .file_refs()
                .map(|refs| refs.iter().map(|f| f.path.clone()).collect())
                .unwrap_or_default();
            let img_path = entry
                .image_attachment()
                .map(|att| ws.data_dir.join("attachments").join(&att.rel_path));
            (key, files, img_path)
        };
        self.cached_entry_key = Some(key);
        self.cached_file_exists = file_paths.iter().map(|p| Path::new(p).exists()).collect();
        self.cached_image_exists = image_path.map(|p| p.is_file());
    }

    fn dismiss_or_return_original(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let in_trans = !matches!(
            self.workspace.read(cx).translation.state(),
            TranslationViewState::Idle
        );
        if in_trans {
            self.workspace
                .update(cx, |ws, cx| ws.return_translation_to_original(cx));
            return;
        }
        let trim_gen = self.workspace.update(cx, |ws, cx| {
            close_panel_and_preview_from(ws, Some(window), true, cx);
            ws.bump_idle_trim_generation()
        });
        spawn_idle_memory_trim(self.workspace.clone(), trim_gen, cx);
    }

    fn on_dismiss_action(&mut self, _: &DismissPanel, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_or_return_original(window, cx);
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let ks = &event.keystroke;
        let is_macos = snipark_platform::is_macos();
        let primary = if is_macos {
            ks.modifiers.platform
        } else {
            ks.modifiers.control
        };

        if ks.key == "escape" {
            self.dismiss_or_return_original(window, cx);
            cx.stop_propagation();
            return;
        }
        if ks.key == "," && primary {
            request_open_settings_at(&self.workspace, None, cx);
            cx.stop_propagation();
            return;
        }
        match ks.key.as_str() {
            "up" => {
                self.workspace.update(cx, |ws, cx| {
                    ws.select_prev(cx);
                });
                cx.stop_propagation();
                return;
            }
            "down" => {
                self.workspace.update(cx, |ws, cx| {
                    ws.select_next(cx);
                });
                cx.stop_propagation();
                return;
            }
            "pageup" => {
                let cur = self.scroll_handle.offset().y.as_f32();
                let next = (cur + PAGE_SCROLL_STEP_PX).min(0.0);
                self.scroll_handle
                    .set_offset(gpui::point(px(0.0), px(next)));
                cx.notify();
                cx.stop_propagation();
                return;
            }
            "pagedown" => {
                let cur = self.scroll_handle.offset().y.as_f32();
                let max_y = self.scroll_handle.max_offset().y.as_f32().max(0.0);
                let next = (cur - PAGE_SCROLL_STEP_PX).clamp(-max_y, 0.0);
                self.scroll_handle
                    .set_offset(gpui::point(px(0.0), px(next)));
                cx.notify();
                cx.stop_propagation();
                return;
            }
            _ => {}
        }

        let chord = keystroke_to_chord(ks);
        let matched = {
            let ws = self.workspace.read(cx);
            match_panel_shortcut(&ws.keybindings, chord.modifiers, &chord.key, false)
        };
        if let Some(cmd) = matched {
            let handled = self.workspace.update(cx, |ws, cx| {
                ws.dispatch_panel_command(cmd, Some(window), cx)
            });
            if handled {
                cx.stop_propagation();
            }
        }
    }
    fn handle_pointer_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.seg_drag.borrow().is_dragging() {
            return;
        }
        if !event.dragging() {
            self.finish_seg_drag(window, cx);
            return;
        }
        if self
            .seg_drag
            .borrow_mut()
            .update_pointer_x(event.position.x.as_f32())
        {
            window.refresh();
        }
    }

    fn finish_seg_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.seg_drag.borrow_mut().finish_drag(Some(window), cx) {
            window.refresh();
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
        self.sync_fs_caches(cx);
        let (
            theme_mode,
            locale,
            hide_preview,
            selected,
            translation_state,
            target_language,
            force_load_id,
            data_dir,
            glass_settings,
            glass_image,
            resolved_dark,
            has_backdrop,
            capture_excluded,
            anim_phase,
            open_anim_epoch,
            close_anim_epoch,
            preview_side,
            json_preview_mode,
        ) = {
            let ws = self.workspace.read(cx);
            (
                ws.settings.theme,
                ws.locale,
                ws.settings.privacy.hide_preview_content,
                ws.displayed_bubble_entry().cloned(),
                ws.translation.state().clone(),
                ws.settings.translation.target_language,
                ws.force_load_large_image_id.clone(),
                ws.data_dir.clone(),
                ws.settings.glass,
                ws.bubble_glass_image.clone(),
                ws.resolved_dark,
                ws.has_panel_backdrop(),
                ws.preview_capture_excluded,
                ws.bubble_anim_phase,
                ws.bubble_open_anim_epoch,
                ws.bubble_close_anim_epoch,
                ws.preview_side,
                ws.json_preview_mode,
            )
        };

        let is_solid = glass_settings.engine == GlassEngine::Solid;
        let reduce_motion = snipark_platform::prefers_reduced_motion();
        let opacity_only_motion = GLASS_SHADOW_PAD <= 0.0 || reduce_motion;
        let theme = if !is_solid && (glass_image.is_some() || has_backdrop) {
            if resolved_dark {
                ThemeTokens::dark()
            } else {
                ThemeTokens::light()
            }
        } else {
            ThemeTokens::resolve(theme_mode, window.appearance())
        };
        let has_optical_backing =
            glass_image.is_some() || snipark_platform::has_native_liquid_glass();
        let surface_bg = theme.floating_surface_bg(glass_settings.engine, has_optical_backing);
        let slide_dir: f32 = if preview_side == PlacementSide::Left {
            1.0
        } else {
            -1.0
        };

        let body = render_preview_body(
            PreviewBodyProps {
                workspace: self.workspace.clone(),
                theme,
                glass: glass_settings,
                capture_excluded,
                shadow_pad_logical: GLASS_SHADOW_PAD,
                locale,
                hide_preview,
                selected,
                translation_state,
                target_language,
                seg_drag: Some(self.seg_drag.clone()),
                force_load_id,
                data_dir: &data_dir,
                scroll_handle: Some(&self.scroll_handle),
                cached_file_exists: Some(&self.cached_file_exists),
                cached_image_exists: self.cached_image_exists,
                json_preview_mode,
            },
            cx,
        );

        let card = div()
            .id("preview-bubble-root")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_dismiss_action))
            .on_key_down(cx.listener(Self::on_key_down))
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .rounded(px(RADIUS_BUBBLE))
            .overflow_hidden()
            .bg(surface_bg)
            .when(is_solid, |el| el.border_1().border_color(theme.border))
            .child(body);

        let glass_shell = div()
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .children(render_glass_backdrop_outset(glass_image, GLASS_SHADOW_PAD))
            .child(card);

        let root = div()
            .relative()
            .size_full()
            .on_mouse_move(cx.listener(Self::handle_pointer_move))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, window, cx| {
                    this.finish_seg_drag(window, cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, window, cx| {
                    this.finish_seg_drag(window, cx);
                }),
            )
            .child(glass_shell);

        if anim_phase == BubbleAnimPhase::Closing {
            let close_ms = motion_duration_ms(55, reduce_motion);
            root.with_animation(
                ("bubble-close", close_anim_epoch),
                Animation::new(Duration::from_millis(close_ms)),
                move |el, delta| {
                    let ease = delta * delta;
                    if opacity_only_motion {
                        el.opacity((1.0 - ease).max(0.0)).p(px(GLASS_SHADOW_PAD))
                    } else {
                        let pad_x = GLASS_SHADOW_PAD + ease * 10.0;
                        let pad_y = GLASS_SHADOW_PAD + ease * 10.0;
                        let shift = slide_dir * 10.0 * ease;
                        el.opacity((1.0 - ease).max(0.0))
                            .pl(px((pad_x + shift).max(2.0)))
                            .pr(px((pad_x - shift).max(2.0)))
                            .pt(px(pad_y))
                            .pb(px(pad_y))
                    }
                },
            )
            .into_any_element()
        } else {
            let base_spring = if is_solid {
                SPRING_SOLID_SNAP
            } else {
                SPRING_BUBBLE_ENTER
            };
            let spring_cfg = spring_for_motion(base_spring, reduce_motion);
            let (dur, easing) = sampled_easing(spring_cfg, 0.008);
            let stretch_x = if is_solid { 8.0 } else { 18.0 };
            let stretch_y = if is_solid { 10.0 } else { 20.0 };
            let min_pad = (GLASS_SHADOW_PAD * 0.25).max(0.0);
            let anchor_x = if preview_side == PlacementSide::Left {
                1.0f32
            } else {
                0.0f32
            };

            root.with_animation(
                ("bubble-open", open_anim_epoch),
                Animation::new(dur).with_easing(easing),
                move |el, delta| {
                    let opacity = (delta * 1.65).clamp(0.0, 1.0);
                    if opacity_only_motion {
                        el.opacity(opacity).p(px(GLASS_SHADOW_PAD))
                    } else {
                        let remain = 1.0 - delta;
                        let pl =
                            (GLASS_SHADOW_PAD + remain * anchor_x * stretch_x * 2.0).max(min_pad);
                        let pr = (GLASS_SHADOW_PAD + remain * (1.0 - anchor_x) * stretch_x * 2.0)
                            .max(min_pad);
                        let py = (GLASS_SHADOW_PAD + remain * stretch_y).max(min_pad);
                        el.opacity(opacity)
                            .pl(px(pl))
                            .pr(px(pr))
                            .pt(px(py))
                            .pb(px(py))
                    }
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

/// Parameters for [`render_preview_body`], shared between `PreviewBubbleView` and `MainPanelView`'s
/// narrow-screen `Embedded` preview mode.
pub struct PreviewBodyProps<'a> {
    pub workspace: Entity<WorkspaceModel>,
    pub theme: ThemeTokens,
    pub glass: GlassSettings,
    pub capture_excluded: bool,
    pub shadow_pad_logical: f32,
    pub locale: ResolvedLocale,
    pub hide_preview: bool,
    pub selected: Option<Entry>,
    pub translation_state: TranslationViewState,
    pub target_language: TranslationTargetLanguage,
    pub seg_drag: Option<SegmentedDragState>,
    pub force_load_id: Option<EntryId>,
    pub data_dir: &'a Path,
    pub scroll_handle: Option<&'a ScrollHandle>,
    pub cached_file_exists: Option<&'a [bool]>,
    pub cached_image_exists: Option<bool>,
    pub json_preview_mode: JsonPreviewMode,
}

/// Pure content-only preview body shared between the floating Liquid Glass bubble and the
/// narrow-screen `Embedded` fallback inside `MainPanelView`.
pub fn render_preview_body(props: PreviewBodyProps<'_>, cx: &mut App) -> AnyElement {
    let PreviewBodyProps {
        workspace,
        theme,
        glass,
        capture_excluded,
        shadow_pad_logical,
        locale,
        hide_preview,
        selected,
        translation_state,
        target_language,
        seg_drag,
        force_load_id,
        data_dir,
        scroll_handle,
        cached_file_exists,
        cached_image_exists,
        json_preview_mode,
    } = props;
    let is_glass = glass.engine != GlassEngine::Solid;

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

    let ws_switch = workspace.clone();
    let on_switch_provider: SwitchProviderHandler = Rc::new(move |provider, cx| {
        ws_switch.update(cx, |ws, cx| {
            ws.switch_translation_provider(provider, cx);
        });
    });
    let ws_target = workspace.clone();
    let on_switch_target_lang: SwitchTargetLangHandler = Rc::new(move |lang, cx| {
        ws_target.update(cx, |ws, cx| {
            ws.switch_translation_target_lang(lang, cx);
        });
    });
    let switcher_ctx = SwitcherGlassContext {
        locale,
        theme,
        glass,
        capture_excluded,
        shadow_pad_logical,
        id_prefix: "preview-trans",
        drag_state: seg_drag,
    };

    match translation_state {
        TranslationViewState::NeedsConsent { provider } => {
            let ws_ok = workspace.clone();
            let ws_cancel = workspace.clone();
            let prov_name = localized_provider_name(provider, locale);
            let domain = provider.display_domain();
            div()
                .id("preview-trans-consent-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .p(px(14.0))
                .child(render_provider_switcher_bar(
                    provider,
                    &switcher_ctx,
                    on_switch_provider,
                    cx,
                ))
                .child(render_target_lang_switcher_bar(
                    target_language,
                    &switcher_ctx,
                    on_switch_target_lang,
                    cx,
                ))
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
                            &[("provider", prov_name), ("domain", domain)],
                        )),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(solid_button(
                            "consent-accept",
                            t(locale, TextKey::PreviewTranslateConsentAccept),
                            SolidButtonTone::Primary,
                            true,
                            None,
                            theme,
                            move |_, cx| {
                                ws_ok.update(cx, |ws, cx| {
                                    ws.accept_translation_consent_and_run(cx);
                                });
                            },
                        ))
                        .child(subtle_button(
                            "consent-cancel",
                            t(locale, TextKey::PreviewCancel),
                            true,
                            None,
                            None,
                            theme,
                            move |_, cx| {
                                ws_cancel.update(cx, |ws, cx| {
                                    ws.return_translation_to_original(cx);
                                });
                            },
                        )),
                )
                .into_any_element()
        }
        TranslationViewState::NeedsSensitiveConfirm => {
            let ws_go = workspace.clone();
            let ws_cancel = workspace.clone();
            div()
                .id("preview-trans-sensitive-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .p(px(14.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(icon(Icon::ShieldAlert, 14.0, theme.warning))
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.warning)
                                .child(t(locale, TextKey::PreviewTranslateSensitiveTitle)),
                        ),
                )
                .child(
                    div()
                        .p(px(9.0))
                        .rounded(px(RADIUS_ROW))
                        .bg(theme.warning_soft)
                        .text_size(px(12.0))
                        .line_height(px(18.0))
                        .text_color(theme.text_primary)
                        .child(t(locale, TextKey::PreviewTranslateSensitiveBody)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(solid_button(
                            "sens-confirm",
                            t(locale, TextKey::PreviewTranslateSensitiveConfirm),
                            SolidButtonTone::Danger,
                            true,
                            None,
                            theme,
                            move |_, cx| {
                                ws_go.update(cx, |ws, cx| ws.trigger_translation(true, cx));
                            },
                        ))
                        .child(subtle_button(
                            "sens-cancel",
                            t(locale, TextKey::PreviewCancel),
                            true,
                            None,
                            None,
                            theme,
                            move |_, cx| {
                                ws_cancel.update(cx, |ws, cx| {
                                    ws.return_translation_to_original(cx);
                                });
                            },
                        )),
                )
                .into_any_element()
        }
        TranslationViewState::Loading {
            provider,
            target_lang_code,
            ..
        } => {
            let ws_cancel = workspace.clone();
            let lang_label = localized_lang_name(&target_lang_code, locale);
            div()
                .id("preview-trans-loading-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .p(px(14.0))
                .child(render_provider_switcher_bar(
                    provider,
                    &switcher_ctx,
                    on_switch_provider,
                    cx,
                ))
                .child(render_target_lang_switcher_bar(
                    target_language,
                    &switcher_ctx,
                    on_switch_target_lang,
                    cx,
                ))
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(10.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(7.0))
                                .text_size(px(12.5))
                                .text_color(theme.text_secondary)
                                .child(icon(Icon::Sparkles, 14.0, theme.accent))
                                .child(t_args(
                                    locale,
                                    TextKey::PreviewTranslating,
                                    &[("lang", &lang_label)],
                                )),
                        )
                        .child(subtle_button(
                            "translate-cancel-btn",
                            t(locale, TextKey::PreviewCancel),
                            true,
                            None,
                            None,
                            theme,
                            move |_, cx| {
                                ws_cancel.update(cx, |ws, cx| {
                                    ws.return_translation_to_original(cx);
                                });
                            },
                        )),
                )
                .into_any_element()
        }
        TranslationViewState::Translated {
            text,
            provider,
            target_lang_code,
        } => {
            let ws_orig = workspace.clone();
            let ws_paste = workspace.clone();
            let ws_copy = workspace.clone();
            let lang_label = localized_lang_name(&target_lang_code, locale);
            let enter_key = format_keycap_label("Enter");
            let esc_key = format_keycap_label("Esc");

            let pill_bg = if is_glass {
                theme.glass_btn_bg
            } else {
                theme.chip_bg
            };
            let pill_hover = if is_glass {
                theme.glass_btn_hover_bg
            } else {
                theme.row_hover_bg
            };
            let pill_rim = if is_glass {
                theme.glass_btn_rim
            } else {
                gpui::transparent_black()
            };

            let mut scroll_box = div()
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
                .child(text);
            if let Some(sh) = scroll_handle {
                scroll_box = scroll_box.track_scroll(sh);
            }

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
                        .gap(px(6.0))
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
                                    &[("lang", &lang_label)],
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
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0))
                                        .px(px(8.0))
                                        .py(px(3.0))
                                        .rounded_full()
                                        .bg(theme.accent_solid)
                                        .when(is_glass, |el| {
                                            el.border_1()
                                                .border_color(rgba(0xFFFFFF44))
                                                .shadow(theme.control_lift_shadow())
                                        })
                                        .hover(|s| s.opacity(0.90))
                                        .text_size(px(10.5))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(theme.text_on_accent)
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_click(move |_, window, cx| {
                                            cx.stop_propagation();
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
                                        .child(t(locale, TextKey::CmdPaste))
                                        .child(
                                            div().text_size(px(9.5)).opacity(0.82).child(enter_key),
                                        ),
                                )
                                .child(
                                    div()
                                        .id("btn-copy-translated")
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .gap(px(3.0))
                                        .px(px(7.0))
                                        .py(px(3.0))
                                        .rounded_full()
                                        .bg(pill_bg)
                                        .border_1()
                                        .border_color(pill_rim)
                                        .when(is_glass, |el| el.shadow(theme.control_lift_shadow()))
                                        .hover(move |s| s.bg(pill_hover))
                                        .text_size(px(10.5))
                                        .text_color(theme.text_primary)
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_click(move |_, window, cx| {
                                            cx.stop_propagation();
                                            ws_copy.update(cx, |ws, cx| {
                                                ws.execute_paste_or_copy(
                                                    true,
                                                    false,
                                                    true,
                                                    Some(window),
                                                    cx,
                                                );
                                            });
                                        })
                                        .child(icon(Icon::Copy, 10.0, theme.text_secondary))
                                        .child(t(locale, TextKey::PreviewCopyTranslated)),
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
                                        .rounded_full()
                                        .bg(pill_bg)
                                        .border_1()
                                        .border_color(pill_rim)
                                        .when(is_glass, |el| el.shadow(theme.control_lift_shadow()))
                                        .hover(move |s| s.bg(pill_hover))
                                        .text_size(px(10.5))
                                        .text_color(theme.text_secondary)
                                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                            cx.stop_propagation();
                                            ws_orig.update(cx, |ws, cx| {
                                                ws.return_translation_to_original(cx);
                                            });
                                        })
                                        .child(icon(Icon::ArrowLeft, 10.0, theme.text_secondary))
                                        .child(t(locale, TextKey::PreviewOriginalTab))
                                        .child(
                                            div().text_size(px(9.5)).opacity(0.75).child(esc_key),
                                        ),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .px(px(12.0))
                        .pb(px(6.0))
                        .child(render_provider_switcher_bar(
                            provider,
                            &switcher_ctx,
                            on_switch_provider,
                            cx,
                        ))
                        .child(render_target_lang_switcher_bar(
                            target_language,
                            &switcher_ctx,
                            on_switch_target_lang,
                            cx,
                        )),
                )
                .child(scroll_box)
                .into_any_element()
        }
        TranslationViewState::Error {
            message,
            provider,
            retryable,
        } => {
            let ws_open = workspace.clone();
            let ws_retry = workspace.clone();
            let ws_orig = workspace.clone();
            let needs_settings =
                !retryable && message == t(locale, TextKey::PreviewTranslateNotConfigured);
            div()
                .id("preview-trans-error-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .p(px(14.0))
                .child(render_provider_switcher_bar(
                    provider,
                    &switcher_ctx,
                    on_switch_provider,
                    cx,
                ))
                .child(render_target_lang_switcher_bar(
                    target_language,
                    &switcher_ctx,
                    on_switch_target_lang,
                    cx,
                ))
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(8.0))
                        .p(px(10.0))
                        .rounded(px(RADIUS_ROW))
                        .bg(theme.danger_soft)
                        .child(div().pt(px(2.0)).child(icon(
                            Icon::AlertTriangle,
                            14.0,
                            theme.danger,
                        )))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(12.0))
                                .line_height(px(17.5))
                                .text_color(theme.danger)
                                .child(message),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .when(needs_settings, |el| {
                            el.child(solid_button(
                                "btn-open-translate-settings",
                                t(locale, TextKey::PreviewTranslateOpenSettings),
                                SolidButtonTone::Primary,
                                true,
                                Some(Icon::Settings),
                                theme,
                                move |_, cx| {
                                    request_open_settings_at(
                                        &ws_open,
                                        Some(SettingsTab::Translation),
                                        cx,
                                    );
                                },
                            ))
                        })
                        .when(retryable, |el| {
                            el.child(solid_button(
                                "btn-retry-translate",
                                t(locale, TextKey::PreviewTranslateRetry),
                                SolidButtonTone::Primary,
                                true,
                                Some(Icon::Refresh),
                                theme,
                                move |_, cx| {
                                    ws_retry.update(cx, |ws, cx| {
                                        ws.trigger_translation(true, cx);
                                    });
                                },
                            ))
                        })
                        .child(subtle_button(
                            "btn-err-original",
                            t(locale, TextKey::PreviewOriginalTab),
                            true,
                            None,
                            None,
                            theme,
                            move |_, cx| {
                                ws_orig.update(cx, |ws, cx| {
                                    ws.return_translation_to_original(cx);
                                });
                            },
                        )),
                )
                .into_any_element()
        }
        TranslationViewState::Idle => {
            let has_open_ocr_window = workspace
                .read(cx)
                .host_callbacks
                .on_open_ocr_window_entry
                .is_some();
            render_original_entry_content(
                &entry,
                has_open_ocr_window,
                &PreviewBodyProps {
                    workspace,
                    theme,
                    glass,
                    capture_excluded,
                    shadow_pad_logical,
                    locale,
                    hide_preview,
                    selected: None,
                    translation_state: TranslationViewState::Idle,
                    target_language,
                    seg_drag: switcher_ctx.drag_state,
                    force_load_id,
                    data_dir,
                    scroll_handle,
                    cached_file_exists,
                    cached_image_exists,
                    json_preview_mode,
                },
            )
        }
    }
}

fn render_original_entry_content(
    entry: &Entry,
    has_open_ocr_window: bool,
    props: &PreviewBodyProps<'_>,
) -> AnyElement {
    let theme = props.theme;
    let locale = props.locale;
    let workspace = props.workspace.clone();
    let force_load_id = props.force_load_id.clone();
    let data_dir = props.data_dir;
    let scroll_handle = props.scroll_handle;
    let cached_file_exists = props.cached_file_exists;
    let cached_image_exists = props.cached_image_exists;

    match entry.kind {
        ContentKind::Image => {
            let Some(att) = entry.image_attachment() else {
                return render_missing_image_fallback(theme, locale);
            };
            let full_path = data_dir.join("attachments").join(&att.rel_path);
            let exists = cached_image_exists.unwrap_or_else(|| full_path.is_file());
            if !exists {
                return render_missing_image_fallback(theme, locale);
            }

            let over_budget = att.byte_size > AUTO_DECODE_IMAGE_BUDGET_BYTES
                && force_load_id.as_ref() != Some(&entry.id);
            if over_budget {
                let size_label = format_bytes(att.byte_size);
                let dims_label = (att.width > 0 && att.height > 0).then(|| {
                    t_args(
                        locale,
                        TextKey::PreviewImageBudgetDims,
                        &[
                            ("width", &att.width.to_string()),
                            ("height", &att.height.to_string()),
                            ("size", &size_label),
                        ],
                    )
                });
                let id = entry.id.clone();
                return div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(8.0))
                    .p(px(16.0))
                    .when_some(dims_label, |el, dims| {
                        el.child(
                            div()
                                .px(px(8.0))
                                .py(px(3.0))
                                .rounded(px(RADIUS_CHIP))
                                .bg(theme.chip_bg)
                                .font_family("monospace")
                                .text_size(px(11.0))
                                .text_color(theme.text_primary)
                                .child(dims),
                        )
                    })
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
                    .child(solid_button(
                        "btn-force-load-img",
                        t(locale, TextKey::PreviewImageLoadAnyway),
                        SolidButtonTone::Primary,
                        true,
                        None,
                        theme,
                        move |_, cx| {
                            workspace.update(cx, |ws, cx| {
                                ws.force_load_large_image_id = Some(id.clone());
                                cx.notify();
                            });
                        },
                    ))
                    .into_any_element();
            }

            let inset_outline = if theme.is_dark {
                rgba(0xFFFFFF1A)
            } else {
                rgba(0x00000014)
            };
            let ocr_preview = entry
                .ocr_text
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let has_ocr = ocr_preview.is_some();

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
                        .min_h(if has_ocr { px(88.0) } else { px(0.0) })
                        .when(has_ocr, |el| el.max_h(px(192.0)))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(RADIUS_IMAGE_INNER))
                        .border_1()
                        .border_color(inset_outline)
                        .overflow_hidden()
                        .child(
                            img(full_path)
                                .size_full()
                                .min_w_0()
                                .min_h_0()
                                .max_w_full()
                                .max_h_full()
                                .object_fit(ObjectFit::Contain),
                        ),
                );

            if let Some(ocr_txt) = ocr_preview {
                let ws_copy = workspace.clone();
                let ws_trans = workspace.clone();
                let ws_expand = workspace.clone();
                let id_copy = entry.id.clone();
                let id_trans = entry.id.clone();
                let id_expand = entry.id.clone();
                let ocr_txt_expand = ocr_txt.clone();
                container = container.child(
                    div()
                        .flex_1()
                        .min_h(px(120.0))
                        .w_full()
                        .min_w_0()
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .gap(px(5.0))
                        .rounded(px(RADIUS_IMAGE_INNER))
                        .bg(theme.input_bg)
                        .border_1()
                        .border_color(theme.divider)
                        .px(px(9.0))
                        .py(px(7.0))
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0))
                                        .text_size(px(10.5))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(theme.text_tertiary)
                                        .child(icon(Icon::ScanText, 11.0, theme.accent))
                                        .child(t(locale, TextKey::CmdRunOcr)),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0))
                                        .child(
                                            div()
                                                .id("preview-ocr-copy-btn")
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .gap(px(3.0))
                                                .px(px(6.5))
                                                .py(px(2.5))
                                                .rounded(px(5.0))
                                                .bg(theme.chip_bg)
                                                .hover(|s| s.bg(theme.row_hover_bg))
                                                .text_size(px(10.5))
                                                .font_weight(gpui::FontWeight::MEDIUM)
                                                .text_color(theme.text_primary)
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    move |_, _, cx| {
                                                        cx.stop_propagation();
                                                        ws_copy.update(cx, |ws, cx| {
                                                            ws.copy_ocr_text(&id_copy, cx);
                                                        });
                                                    },
                                                )
                                                .child(icon(Icon::Copy, 10.0, theme.text_secondary))
                                                .child(t(locale, TextKey::CmdCopyOcrText)),
                                        )
                                        .child(
                                            div()
                                                .id("preview-ocr-translate-btn")
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .gap(px(3.0))
                                                .px(px(6.5))
                                                .py(px(2.5))
                                                .rounded(px(5.0))
                                                .bg(theme.accent_solid)
                                                .hover(|s| s.opacity(0.90))
                                                .text_size(px(10.5))
                                                .font_weight(gpui::FontWeight::MEDIUM)
                                                .text_color(theme.text_on_accent)
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    move |_, _, cx| {
                                                        cx.stop_propagation();
                                                        ws_trans.update(cx, |ws, cx| {
                                                            ws.translate_ocr_text(&id_trans, cx);
                                                        });
                                                    },
                                                )
                                                .child(icon(
                                                    Icon::Languages,
                                                    10.0,
                                                    theme.text_on_accent,
                                                ))
                                                .child(t(locale, TextKey::CmdTranslateOcrText)),
                                        )
                                        .when(has_open_ocr_window, |el| {
                                            el.child(
                                                div()
                                                    .id("preview-ocr-expand-btn")
                                                    .cursor_pointer()
                                                    .w(px(22.0))
                                                    .h(px(20.0))
                                                    .rounded(px(5.0))
                                                    .bg(theme.chip_bg)
                                                    .hover(|s| s.bg(theme.row_hover_bg))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .tooltip(move |_, cx| {
                                                        simple_tooltip(
                                                            t(
                                                                locale,
                                                                TextKey::PreviewOpenOcrWindow,
                                                            ),
                                                            theme,
                                                            cx,
                                                        )
                                                    })
                                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                        cx.stop_propagation();
                                                    })
                                                    .on_click(move |_, window, cx| {
                                                        cx.stop_propagation();
                                                        request_open_ocr_window(
                                                            &ws_expand,
                                                            id_expand.clone(),
                                                            ocr_txt_expand.clone(),
                                                            Some(window),
                                                            cx,
                                                        );
                                                    })
                                                    .child(icon(
                                                        Icon::Maximize,
                                                        10.5,
                                                        theme.text_secondary,
                                                    )),
                                            )
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .id("preview-image-ocr-text")
                                .flex_1()
                                .min_h_0()
                                .min_w_0()
                                .overflow_y_scroll()
                                .text_size(px(12.0))
                                .line_height(px(17.5))
                                .text_color(theme.text_secondary)
                                .child(ocr_txt),
                        ),
                );
            }
            container.into_any_element()
        }
        ContentKind::File => {
            let files = entry.file_refs().unwrap_or(&[]);
            let mut list = div()
                .id("preview-file-list")
                .flex_1()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .p(px(10.0))
                .children(files.iter().enumerate().map(|(idx, f)| {
                    let exists = cached_file_exists
                        .and_then(|slice| slice.get(idx).copied())
                        .unwrap_or_else(|| Path::new(&f.path).exists());
                    let status = if exists {
                        t(locale, TextKey::PreviewFileAvailable)
                    } else {
                        t(locale, TextKey::PreviewFileMissing)
                    };
                    let status_color = if exists { theme.success } else { theme.danger };
                    let display_path = middle_truncate_path(&f.path, 52);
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
                                .child(display_path),
                        )
                }));
            if let Some(sh) = scroll_handle {
                list = list.track_scroll(sh);
            }
            list.into_any_element()
        }
        ContentKind::Code => {
            let styled = parse_rich_entry(entry.html(), entry.rtf(), theme.is_dark, theme.accent);
            let raw = entry.plain_text().unwrap_or(&entry.summary);

            if let Some(color) = parse_color(raw) {
                return render_color_preview_card(color, raw, workspace, theme, locale);
            }

            if let Some(json_val) = parse_structured_json(raw) {
                let json_mode = props.json_preview_mode;
                let displayed = match json_mode {
                    JsonPreviewMode::Pretty => {
                        serde_json::to_string_pretty(&json_val).unwrap_or_else(|_| raw.to_string())
                    }
                    JsonPreviewMode::Folded => format_json_folded(&json_val, 1),
                    JsonPreviewMode::Raw => raw.to_string(),
                };
                let total_chars = displayed.chars().count();
                let truncated = total_chars > PREVIEW_CHAR_LIMIT;
                let clipped: String = displayed.chars().take(PREVIEW_CHAR_LIMIT).collect();
                let highlighted = highlight_code_text(&clipped, CodeLanguage::Json, theme.is_dark);

                let mode_pill = |id: &'static str,
                                 label: &'static str,
                                 target: JsonPreviewMode,
                                 ws_m: Entity<WorkspaceModel>| {
                    let active = json_mode == target;
                    div()
                        .id(id)
                        .cursor_pointer()
                        .px(px(6.5))
                        .py(px(2.0))
                        .rounded(px(5.0))
                        .bg(if active {
                            theme.accent_solid
                        } else {
                            theme.chip_bg
                        })
                        .hover(|s| if active { s } else { s.bg(theme.row_hover_bg) })
                        .text_size(px(10.0))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(if active {
                            theme.text_on_accent
                        } else {
                            theme.text_secondary
                        })
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            cx.stop_propagation();
                            ws_m.update(cx, |ws, cx| ws.set_json_preview_mode(target, cx));
                        })
                        .child(label)
                };

                let raw_pretty = raw.to_string();
                let raw_min = raw.to_string();
                let ws_pretty = workspace.clone();
                let ws_min = workspace.clone();

                let header = div()
                    .flex_shrink_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(5.0))
                    .px(px(12.0))
                    .py(px(7.0))
                    .border_b_1()
                    .border_color(theme.divider)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .px(px(5.5))
                                    .py(px(1.5))
                                    .rounded(px(4.0))
                                    .bg(theme.accent_soft)
                                    .font_family("monospace")
                                    .text_size(px(10.0))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme.accent)
                                    .child("JSON"),
                            )
                            .child(mode_pill(
                                "json-mode-pretty",
                                t(locale, TextKey::PreviewJsonPretty),
                                JsonPreviewMode::Pretty,
                                workspace.clone(),
                            ))
                            .child(mode_pill(
                                "json-mode-fold",
                                t(locale, TextKey::PreviewJsonFold),
                                JsonPreviewMode::Folded,
                                workspace.clone(),
                            ))
                            .child(mode_pill(
                                "json-mode-raw",
                                t(locale, TextKey::PreviewJsonRaw),
                                JsonPreviewMode::Raw,
                                workspace,
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .id("json-copy-pretty")
                                    .cursor_pointer()
                                    .px(px(6.0))
                                    .py(px(2.0))
                                    .rounded(px(5.0))
                                    .bg(theme.chip_bg)
                                    .hover(|s| s.bg(theme.row_hover_bg))
                                    .text_size(px(10.0))
                                    .text_color(theme.text_primary)
                                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                        cx.stop_propagation();
                                        let r = raw_pretty.clone();
                                        ws_pretty.update(cx, |ws, cx| {
                                            ws.copy_transformed_text(
                                                &r,
                                                TextTransform::JsonPretty,
                                                cx,
                                            );
                                        });
                                    })
                                    .child(t(locale, TextKey::PreviewCopyPretty)),
                            )
                            .child(
                                div()
                                    .id("json-copy-min")
                                    .cursor_pointer()
                                    .px(px(6.0))
                                    .py(px(2.0))
                                    .rounded(px(5.0))
                                    .bg(theme.chip_bg)
                                    .hover(|s| s.bg(theme.row_hover_bg))
                                    .text_size(px(10.0))
                                    .text_color(theme.text_secondary)
                                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                        cx.stop_propagation();
                                        let r = raw_min.clone();
                                        ws_min.update(cx, |ws, cx| {
                                            ws.copy_transformed_text(
                                                &r,
                                                TextTransform::JsonMinify,
                                                cx,
                                            );
                                        });
                                    })
                                    .child(t(locale, TextKey::PreviewCopyMinified)),
                            ),
                    );

                let mut box_el = div()
                    .id("preview-json-scroll")
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .w_full()
                    .overflow_y_scroll()
                    .px(px(14.0))
                    .py(px(10.0))
                    .font_family("monospace")
                    .text_size(px(12.0))
                    .line_height(px(19.0))
                    .text_color(theme.text_primary)
                    .child(highlighted)
                    .when(truncated, |el| {
                        el.child(render_truncation_pill(total_chars, theme, locale))
                    });
                if let Some(sh) = scroll_handle {
                    box_el = box_el.track_scroll(sh);
                }
                return div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(header)
                    .child(box_el)
                    .into_any_element();
            }

            let detected_lang = detect_code_language(raw);
            let total_chars = raw.chars().count();
            let truncated = total_chars > PREVIEW_CHAR_LIMIT;
            let content: AnyElement = if let Some(rich) = styled {
                rich.into_styled_text().into_any_element()
            } else {
                let clipped: String = raw.chars().take(PREVIEW_CHAR_LIMIT).collect();
                if let Some(lang) = detected_lang {
                    highlight_code_text(&clipped, lang, theme.is_dark).into_any_element()
                } else {
                    div().child(clipped).into_any_element()
                }
            };
            let mut box_el = div()
                .id("preview-code-scroll")
                .flex_1()
                .min_h_0()
                .min_w_0()
                .w_full()
                .overflow_y_scroll()
                .px(px(14.0))
                .py(px(10.0))
                .font_family("monospace")
                .text_size(px(12.0))
                .line_height(px(19.0))
                .text_color(theme.text_primary)
                .child(content)
                .when(truncated, |el| {
                    el.child(render_truncation_pill(total_chars, theme, locale))
                });
            if let Some(sh) = scroll_handle {
                box_el = box_el.track_scroll(sh);
            }
            if let Some(lang) = detected_lang {
                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .px(px(12.0))
                            .py(px(6.0))
                            .border_b_1()
                            .border_color(theme.divider)
                            .child(icon(Icon::Code, 11.5, theme.accent))
                            .child(
                                div()
                                    .font_family("monospace")
                                    .text_size(px(10.5))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme.text_secondary)
                                    .child(lang.label()),
                            ),
                    )
                    .child(box_el)
                    .into_any_element()
            } else {
                box_el.into_any_element()
            }
        }
        ContentKind::Link => {
            let raw = entry.plain_text().unwrap_or(&entry.summary);
            let url_decoded = preview_url_decode_hint(raw);
            let total_chars = raw.chars().count();
            let truncated = total_chars > PREVIEW_CHAR_LIMIT;
            let clipped: String = raw.chars().take(PREVIEW_CHAR_LIMIT).collect();
            let mut box_el = div()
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
                .when(truncated, |el| {
                    el.child(render_truncation_pill(total_chars, theme, locale))
                });
            if let Some(sh) = scroll_handle {
                box_el = box_el.track_scroll(sh);
            }
            if let Some(decoded) = url_decoded {
                let ws_dec = workspace;
                let dec_copy = decoded.clone();
                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .px(px(12.0))
                            .py(px(6.0))
                            .border_b_1()
                            .border_color(theme.divider)
                            .child(
                                div()
                                    .id("preview-link-decode-btn")
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .px(px(7.0))
                                    .py(px(2.5))
                                    .rounded(px(5.0))
                                    .bg(theme.chip_bg)
                                    .hover(|s| s.bg(theme.row_hover_bg))
                                    .text_size(px(10.5))
                                    .text_color(theme.text_primary)
                                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                        cx.stop_propagation();
                                        let val = dec_copy.clone();
                                        let action = t(locale, TextKey::TransformUrlDecode);
                                        let msg = t_args(
                                            locale,
                                            TextKey::ToastTransformCopied,
                                            &[("action", action)],
                                        );
                                        ws_dec.update(cx, |ws, cx| {
                                            ws.copy_direct_value(&val, msg, cx);
                                        });
                                    })
                                    .child(icon(Icon::Sparkles, 10.5, theme.accent))
                                    .child(t(locale, TextKey::PreviewQuickUrlDecode)),
                            ),
                    )
                    .child(box_el)
                    .into_any_element()
            } else {
                box_el.into_any_element()
            }
        }
        ContentKind::Text => {
            let styled = parse_rich_entry(entry.html(), entry.rtf(), theme.is_dark, theme.accent);
            let raw = entry.plain_text().unwrap_or(&entry.summary);

            if let Some(color) = parse_color(raw) {
                return render_color_preview_card(color, raw, workspace, theme, locale);
            }

            let ts_hint = preview_unix_timestamp_hint(raw);
            let url_decoded = preview_url_decode_hint(raw);
            let total_chars = raw.chars().count();
            let truncated = total_chars > PREVIEW_CHAR_LIMIT;
            let content: AnyElement = if let Some(rich) = styled {
                rich.into_styled_text().into_any_element()
            } else {
                let clipped: String = raw.chars().take(PREVIEW_CHAR_LIMIT).collect();
                div().child(clipped).into_any_element()
            };
            let mut box_el = div()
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
                .when(truncated, |el| {
                    el.child(render_truncation_pill(total_chars, theme, locale))
                });
            if let Some(sh) = scroll_handle {
                box_el = box_el.track_scroll(sh);
            }

            if ts_hint.is_some() || url_decoded.is_some() {
                let mut quick_bar = div()
                    .flex_shrink_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.0))
                    .px(px(12.0))
                    .py(px(6.5))
                    .border_b_1()
                    .border_color(theme.divider);

                if let Some(local_str) = ts_hint {
                    let ws_ts = workspace.clone();
                    let ts_copy = local_str.clone();
                    quick_bar = quick_bar.child(
                        div()
                            .id("preview-quick-ts-btn")
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .px(px(7.0))
                            .py(px(2.5))
                            .rounded(px(5.0))
                            .bg(theme.accent_soft)
                            .hover(|s| s.opacity(0.88))
                            .text_size(px(10.5))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.accent)
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                cx.stop_propagation();
                                let val = ts_copy.clone();
                                let action = t(locale, TextKey::TransformTimestampToDate);
                                let msg = t_args(
                                    locale,
                                    TextKey::ToastTransformCopied,
                                    &[("action", action)],
                                );
                                ws_ts.update(cx, |ws, cx| ws.copy_direct_value(&val, msg, cx));
                            })
                            .child(icon(Icon::Clock, 10.5, theme.accent))
                            .child(t_args(
                                locale,
                                TextKey::PreviewQuickTimestamp,
                                &[("time", &local_str)],
                            )),
                    );
                }
                if let Some(decoded) = url_decoded {
                    let ws_dec = workspace;
                    let dec_copy = decoded;
                    quick_bar = quick_bar.child(
                        div()
                            .id("preview-quick-url-btn")
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .px(px(7.0))
                            .py(px(2.5))
                            .rounded(px(5.0))
                            .bg(theme.chip_bg)
                            .hover(|s| s.bg(theme.row_hover_bg))
                            .text_size(px(10.5))
                            .text_color(theme.text_primary)
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                cx.stop_propagation();
                                let val = dec_copy.clone();
                                let action = t(locale, TextKey::TransformUrlDecode);
                                let msg = t_args(
                                    locale,
                                    TextKey::ToastTransformCopied,
                                    &[("action", action)],
                                );
                                ws_dec.update(cx, |ws, cx| ws.copy_direct_value(&val, msg, cx));
                            })
                            .child(icon(Icon::Sparkles, 10.5, theme.accent))
                            .child(t(locale, TextKey::PreviewQuickUrlDecode)),
                    );
                }

                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(quick_bar)
                    .child(box_el)
                    .into_any_element()
            } else {
                box_el.into_any_element()
            }
        }
    }
}

/// Renders the `E05` standalone color preview card with live swatch and one-click HEX/RGB/HSL
/// copy pills (never mutating the original clipboard entry).
fn render_color_preview_card(
    color: ParsedColor,
    raw: &str,
    workspace: Entity<WorkspaceModel>,
    theme: ThemeTokens,
    locale: ResolvedLocale,
) -> AnyElement {
    let hex_str = color.to_hex();
    let rgb_str = color.to_rgb_css();
    let hsl_str = color.to_hsl_css();
    let on_swatch_ink = if color.perceived_luma() > 0.56 {
        rgba(0x090D16E8)
    } else {
        rgba(0xF8FAFCF5)
    };
    let swatch_border = if color.perceived_luma() > 0.72 {
        rgba(0x00000026)
    } else {
        rgba(0xFFFFFF2A)
    };

    let format_row =
        |id: &'static str, tag: &'static str, value: String, ws_c: Entity<WorkspaceModel>| {
            let copy_val = value.clone();
            div()
                .id(id)
                .cursor_pointer()
                .w_full()
                .px(px(9.0))
                .py(px(5.0))
                .rounded(px(RADIUS_CHIP))
                .bg(theme.input_bg)
                .hover(|s| s.bg(theme.row_hover_bg))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    cx.stop_propagation();
                    let val = copy_val.clone();
                    let msg = t_args(locale, TextKey::PreviewColorCopied, &[("value", &val)]);
                    ws_c.update(cx, |ws, cx| ws.copy_direct_value(&val, msg, cx));
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .min_w_0()
                        .child(
                            div()
                                .flex_shrink_0()
                                .w(px(30.0))
                                .text_size(px(10.0))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.text_tertiary)
                                .child(tag),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_family("monospace")
                                .text_size(px(11.5))
                                .text_color(theme.text_primary)
                                .child(value),
                        ),
                )
                .child(icon(Icon::Copy, 11.0, theme.text_secondary))
        };

    div()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .w_full()
        .p(px(11.0))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .w_full()
                .h(px(56.0))
                .rounded(px(RADIUS_IMAGE_INNER))
                .bg(rgba(color.to_rgba_u32()))
                .border_1()
                .border_color(swatch_border)
                .px(px(11.0))
                .py(px(8.0))
                .flex()
                .flex_col()
                .justify_between()
                .child(
                    div()
                        .text_size(px(10.0))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(on_swatch_ink)
                        .opacity(0.84)
                        .child(t(locale, TextKey::PreviewColorTitle)),
                )
                .child(
                    div().flex().items_center().justify_between().child(
                        div()
                            .font_family("monospace")
                            .text_size(px(13.5))
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(on_swatch_ink)
                            .child(raw.trim().to_string()),
                    ),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(format_row(
                    "color-copy-hex",
                    "HEX",
                    hex_str,
                    workspace.clone(),
                ))
                .child(format_row(
                    "color-copy-rgb",
                    "RGB",
                    rgb_str,
                    workspace.clone(),
                ))
                .child(format_row("color-copy-hsl", "HSL", hsl_str, workspace)),
        )
        .into_any_element()
}

fn render_missing_image_fallback(theme: ThemeTokens, locale: ResolvedLocale) -> AnyElement {
    div()
        .flex_1()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(8.0))
        .p(px(16.0))
        .child(
            div()
                .size(px(34.0))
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
                .child(t(locale, TextKey::PreviewImageMissing)),
        )
        .into_any_element()
}

fn render_truncation_pill(
    total_chars: usize,
    theme: ThemeTokens,
    locale: ResolvedLocale,
) -> AnyElement {
    div()
        .mt(px(10.0))
        .px(px(9.0))
        .py(px(5.0))
        .rounded(px(RADIUS_CHIP))
        .bg(theme.chip_bg)
        .text_size(px(11.0))
        .text_color(theme.text_secondary)
        .child(t_args(
            locale,
            TextKey::PreviewTruncatedNotice,
            &[("chars", &total_chars.to_string())],
        ))
        .into_any_element()
}

/// Middle-truncates overly long filesystem paths while preserving both root prefix and filename.
pub fn middle_truncate_path(path: &str, max_chars: usize) -> String {
    let chars: Vec<char> = path.chars().collect();
    if chars.len() <= max_chars || max_chars < 10 {
        return path.to_string();
    }
    let keep_tail = (max_chars * 3) / 5;
    let keep_head = max_chars.saturating_sub(keep_tail + 1);
    let head: String = chars[..keep_head].iter().collect();
    let tail: String = chars[chars.len() - keep_tail..].iter().collect();
    format!("{head}…{tail}")
}

pub fn format_entry_meta(entry: &Entry, locale: ResolvedLocale) -> String {
    match entry.kind {
        ContentKind::Image => {
            if let Some(att) = entry.image_attachment() {
                if att.width > 0 && att.height > 0 {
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
                    format_bytes(att.byte_size)
                }
            } else {
                format_bytes(entry.byte_size)
            }
        }
        ContentKind::File => {
            let count = entry.file_refs().map(|f| f.len()).unwrap_or(0);
            if count == 1 {
                t(locale, TextKey::MetaFileSingular).to_string()
            } else {
                t_args(
                    locale,
                    TextKey::MetaFilesCount,
                    &[("count", &count.to_string())],
                )
            }
        }
        _ => {
            if entry.char_count == 1 && entry.line_count <= 1 {
                t(locale, TextKey::MetaCharSingular).to_string()
            } else if entry.line_count <= 1 {
                t_args(
                    locale,
                    TextKey::MetaCharsSingleLine,
                    &[("chars", &entry.char_count.to_string())],
                )
            } else {
                t_args(
                    locale,
                    TextKey::MetaCharsLines,
                    &[
                        ("chars", &entry.char_count.to_string()),
                        ("lines", &entry.line_count.to_string()),
                    ],
                )
            }
        }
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

#[cfg(test)]
mod tests {
    use snipark_domain::{FileRef, Representation};

    use super::*;

    fn mk_entry(kind: ContentKind, char_count: usize, line_count: usize) -> Entry {
        let now = Utc::now();
        Entry {
            id: EntryId::new(),
            kind,
            payload_hash: "h".into(),
            summary: "s".into(),
            char_count,
            line_count,
            byte_size: char_count as u64,
            pinned: false,
            favorited: false,
            locked: false,
            is_sensitive: false,
            content_version: 1,
            created_at: now,
            last_copied_at: now,
            representations: Vec::new(),
            occurrences: Vec::new(),
            category_ids: Vec::new(),
            ocr_text: None,
        }
    }

    #[test]
    fn formats_singular_single_line_and_plural_entry_metadata() {
        let one_char = mk_entry(ContentKind::Text, 1, 1);
        assert_eq!(format_entry_meta(&one_char, ResolvedLocale::EnUs), "1 char");
        assert_eq!(format_entry_meta(&one_char, ResolvedLocale::ZhCn), "1 字符");

        let single_line = mk_entry(ContentKind::Text, 42, 1);
        assert_eq!(
            format_entry_meta(&single_line, ResolvedLocale::EnUs),
            "42 chars"
        );
        assert_eq!(
            format_entry_meta(&single_line, ResolvedLocale::ZhCn),
            "42 字符"
        );

        let multi = mk_entry(ContentKind::Text, 120, 4);
        assert_eq!(
            format_entry_meta(&multi, ResolvedLocale::EnUs),
            "120 chars · 4 lines"
        );

        let mut one_file = mk_entry(ContentKind::File, 0, 0);
        one_file
            .representations
            .push(Representation::file_list(vec![FileRef {
                path: "/tmp/a.txt".into(),
                name: "a.txt".into(),
            }]));
        assert_eq!(format_entry_meta(&one_file, ResolvedLocale::EnUs), "1 file");
    }

    #[test]
    fn middle_truncates_long_paths_preserving_head_and_filename() {
        let short = "/Users/dev/notes.md";
        assert_eq!(middle_truncate_path(short, 40), short);

        let long =
            "/Users/developer/Documents/Workspace/Projects/Snipark/screenshots/2026-final.png";
        let cut = middle_truncate_path(long, 36);
        assert!(cut.chars().count() <= 36);
        assert!(cut.contains('…'));
        assert!(cut.ends_with("2026-final.png"));
    }
}
