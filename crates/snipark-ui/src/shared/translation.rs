use std::rc::Rc;
use std::sync::Mutex;

use gpui::{AnyElement, App, Hsla, MouseButton, SharedString, div, prelude::*, px};
use snipark_domain::{
    GlassEngine, GlassSettings, ResolvedLocale, TranslationProvider, TranslationSettings,
    TranslationTargetLanguage,
};
use snipark_i18n::{TextKey, t, t_args};
use snipark_translation::{
    FreeMachineTranslator, TranslationError, TranslationRequest, TranslationResponse,
};

use crate::shared::glass_controls::{
    GlassButtonTone, GlassSegmentItem, GlassSegmentedSpec, SegmentedDragState, glass_action_button,
    render_glass_segmented_control,
};
use crate::shared::icons::{Icon, icon};
use crate::shared::theme::{RADIUS_CARD, ThemeTokens};
use crate::shared::ui_kit::simple_tooltip;

/// Shared preflight gate outcome reused by both Clipboard Preview and Capture/OCR translation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TranslationPreflight {
    Ready,
    OfflineBlocked(String),
    Disabled(String),
    NeedsConsent { provider: TranslationProvider },
}

/// Evaluates offline/enabled/consent gates in a single place so Clipboard and Capture
/// enforce identical privacy & external-transmission guarantees (`doc/10-translation.md`).
pub fn check_translation_preflight(
    settings: &TranslationSettings,
    locale: ResolvedLocale,
) -> TranslationPreflight {
    if settings.offline_only {
        return TranslationPreflight::OfflineBlocked(
            t(locale, TextKey::PreviewTranslateOfflineBlocked).to_string(),
        );
    }
    if !settings.enabled {
        return TranslationPreflight::Disabled(
            t(locale, TextKey::PreviewTranslateNotConfigured).to_string(),
        );
    }
    if !settings.consent_accepted {
        return TranslationPreflight::NeedsConsent {
            provider: settings.provider,
        };
    }
    TranslationPreflight::Ready
}

/// Returns the localized user-facing language label for canonical language codes (`zh-CN`,
/// `en-US`, `ja-JP`, `ko-KR`), falling back to the raw code if unrecognized.
pub fn localized_lang_name(code: &str, locale: ResolvedLocale) -> String {
    match code {
        "zh-CN" => t(locale, TextKey::LangZhCn).to_string(),
        "en-US" => t(locale, TextKey::LangEnUs).to_string(),
        "ja-JP" => t(locale, TextKey::LangJaJp).to_string(),
        "ko-KR" => t(locale, TextKey::LangKoKr).to_string(),
        other => other.to_string(),
    }
}

/// Localized display label for each built-in free keyless translation provider.
pub fn localized_provider_name(
    provider: TranslationProvider,
    locale: ResolvedLocale,
) -> &'static str {
    match provider {
        TranslationProvider::Bing => t(locale, TextKey::TranslationProviderBing),
        TranslationProvider::Google => t(locale, TextKey::TranslationProviderGoogle),
        TranslationProvider::MyMemory => t(locale, TextKey::TranslationProviderMyMemory),
    }
}

/// Compact localized label for target language pills inside translation panels.
pub fn localized_target_lang_short(
    target: TranslationTargetLanguage,
    locale: ResolvedLocale,
) -> &'static str {
    match target {
        TranslationTargetLanguage::FollowUi => t(locale, TextKey::TranslationTargetShortFollow),
        TranslationTargetLanguage::ZhCn => t(locale, TextKey::TranslationTargetShortZh),
        TranslationTargetLanguage::EnUs => t(locale, TextKey::TranslationTargetShortEn),
        TranslationTargetLanguage::JaJp => t(locale, TextKey::TranslationTargetShortJa),
        TranslationTargetLanguage::KoKr => t(locale, TextKey::TranslationTargetShortKo),
    }
}

/// Shared optical Liquid Glass and drag context for translation segmented controls.
#[derive(Clone)]
pub struct SwitcherGlassContext {
    pub locale: ResolvedLocale,
    pub theme: ThemeTokens,
    pub glass: GlassSettings,
    pub capture_excluded: bool,
    pub shadow_pad_logical: f32,
    pub id_prefix: &'static str,
    pub drag_state: Option<SegmentedDragState>,
}

/// Interactive Tahoe Liquid Glass segmented control allowing users to click or drag a Snell
/// refractive glass droplet across built-in free keyless translation providers.
pub fn render_provider_switcher_bar(
    active: TranslationProvider,
    ctx: &SwitcherGlassContext,
    on_select: SwitchProviderHandler,
    cx: &mut App,
) -> AnyElement {
    let control_id = format!("{}-prov-seg", ctx.id_prefix);
    let items: Vec<GlassSegmentItem> = TranslationProvider::ALL
        .into_iter()
        .map(|provider| {
            let cb = Rc::clone(&on_select);
            GlassSegmentItem {
                id: SharedString::from(format!("{}-prov-{provider:?}", ctx.id_prefix)),
                label: SharedString::from(localized_provider_name(provider, ctx.locale)),
                active: provider == active,
                on_select: Rc::new(move |cx| cb(provider, cx)),
            }
        })
        .collect();

    div()
        .flex()
        .items_center()
        .child(render_glass_segmented_control(
            GlassSegmentedSpec {
                control_id: &control_id,
                height: 28.0,
                font_size: 11.0,
                item_px: 10.0,
                glass: ctx.glass,
                theme: ctx.theme,
                capture_excluded: ctx.capture_excluded,
                shadow_pad_logical: ctx.shadow_pad_logical,
                drag_state: ctx.drag_state.clone(),
            },
            items,
            cx,
        ))
        .into_any_element()
}

/// Interactive Tahoe Liquid Glass segmented control allowing users to click or drag a Snell
/// refractive glass droplet across target translation languages.
pub fn render_target_lang_switcher_bar(
    active: TranslationTargetLanguage,
    ctx: &SwitcherGlassContext,
    on_select: SwitchTargetLangHandler,
    cx: &mut App,
) -> AnyElement {
    let control_id = format!("{}-lang-seg", ctx.id_prefix);
    let items: Vec<GlassSegmentItem> = TranslationTargetLanguage::ALL
        .into_iter()
        .map(|lang| {
            let cb = Rc::clone(&on_select);
            GlassSegmentItem {
                id: SharedString::from(format!("{}-lang-{lang:?}", ctx.id_prefix)),
                label: SharedString::from(localized_target_lang_short(lang, ctx.locale)),
                active: lang == active,
                on_select: Rc::new(move |cx| cb(lang, cx)),
            }
        })
        .collect();

    div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(icon(Icon::Globe, 12.0, ctx.theme.text_tertiary))
        .child(render_glass_segmented_control(
            GlassSegmentedSpec {
                control_id: &control_id,
                height: 26.0,
                font_size: 10.5,
                item_px: 8.5,
                glass: ctx.glass,
                theme: ctx.theme,
                capture_excluded: ctx.capture_excluded,
                shadow_pad_logical: ctx.shadow_pad_logical,
                drag_state: ctx.drag_state.clone(),
            },
            items,
            cx,
        ))
        .into_any_element()
}

/// UI state for lightweight inline translation panels (OCR Result Window).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum InlineTranslationState {
    #[default]
    Idle,
    Loading {
        provider: TranslationProvider,
        target_lang_code: String,
    },
    NeedsConsent {
        provider: TranslationProvider,
    },
    Translated {
        text: String,
        provider: TranslationProvider,
        target_lang_code: String,
    },
    Error {
        message: String,
        provider: TranslationProvider,
        needs_config: bool,
        retryable: bool,
    },
}

/// Maps `TranslationError` to `(user_message, needs_config, retryable)`.
pub fn format_translation_error(
    err: &TranslationError,
    locale: ResolvedLocale,
) -> (String, bool, bool) {
    match err {
        TranslationError::OfflineModeBlocked => (
            t(locale, TextKey::PreviewTranslateOfflineBlocked).to_string(),
            false,
            false,
        ),
        TranslationError::Disabled => (
            t(locale, TextKey::PreviewTranslateNotConfigured).to_string(),
            true,
            false,
        ),
        TranslationError::RateLimited => (
            t(locale, TextKey::PreviewTranslateErrRateLimited).to_string(),
            false,
            true,
        ),
        TranslationError::Timeout => (
            t(locale, TextKey::PreviewTranslateErrTimeout).to_string(),
            false,
            true,
        ),
        TranslationError::EmptyResponse => (
            t(locale, TextKey::PreviewTranslateErrEmpty).to_string(),
            false,
            true,
        ),
        TranslationError::Network(detail) => (
            t_args(
                locale,
                TextKey::PreviewTranslateErrNetwork,
                &[("detail", detail.as_str())],
            ),
            false,
            true,
        ),
        TranslationError::ProviderError { status, detail } => {
            let status_s = status.to_string();
            let detail_s = if detail.trim().is_empty() {
                status_s.as_str()
            } else {
                detail.as_str()
            };
            (
                t_args(
                    locale,
                    TextKey::PreviewTranslateErrProvider,
                    &[("status", status_s.as_str()), ("detail", detail_s)],
                ),
                false,
                true,
            )
        }
        TranslationError::TextTooLong { actual, limit } => {
            let actual_s = actual.to_string();
            let limit_s = limit.to_string();
            (
                t_args(
                    locale,
                    TextKey::PreviewTranslateErrTooLong,
                    &[("actual", actual_s.as_str()), ("limit", limit_s.as_str())],
                ),
                false,
                false,
            )
        }
        other => (other.to_string(), false, false),
    }
}

/// Decoupled, reusable free keyless translation executor shared by Capture/OCR and host coordinators.
/// Never touches clipboard history, OS clipboard, or `WorkspaceModel`.
pub struct SharedTranslator {
    translator: FreeMachineTranslator,
    settings: Mutex<TranslationSettings>,
}

impl SharedTranslator {
    pub fn new(translator: FreeMachineTranslator, initial_settings: TranslationSettings) -> Self {
        Self {
            translator,
            settings: Mutex::new(initial_settings),
        }
    }

    pub fn sync_settings(&self, settings: TranslationSettings) {
        if let Ok(mut guard) = self.settings.lock() {
            *guard = settings;
        }
    }

    pub fn settings(&self) -> TranslationSettings {
        self.settings.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn preflight(&self, locale: ResolvedLocale) -> TranslationPreflight {
        let s = self.settings();
        check_translation_preflight(&s, locale)
    }

    /// Evaluates preflight synchronously and returns `(initial_state, should_spawn_request)`.
    /// Callers assign `initial_state` directly on `&mut self`, eliminating any re-entrant
    /// GPUI entity callback during `view.update(...)`.
    pub fn initial_inline_state(&self, locale: ResolvedLocale) -> (InlineTranslationState, bool) {
        let s = self.settings();
        match check_translation_preflight(&s, locale) {
            TranslationPreflight::OfflineBlocked(message) => (
                InlineTranslationState::Error {
                    message,
                    provider: s.provider,
                    needs_config: false,
                    retryable: false,
                },
                false,
            ),
            TranslationPreflight::Disabled(message) => (
                InlineTranslationState::Error {
                    message,
                    provider: s.provider,
                    needs_config: true,
                    retryable: false,
                },
                false,
            ),
            TranslationPreflight::NeedsConsent { provider } => {
                (InlineTranslationState::NeedsConsent { provider }, false)
            }
            TranslationPreflight::Ready => (
                InlineTranslationState::Loading {
                    provider: s.provider,
                    target_lang_code: s.target_language.code(locale).to_string(),
                },
                true,
            ),
        }
    }

    /// Runs a blocking translation request on a background thread without touching the clipboard,
    /// aborting early if `cancel` is set while switching providers/languages or closing the window.
    pub fn translate_blocking(
        &self,
        text: String,
        locale: ResolvedLocale,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<TranslationResponse, TranslationError> {
        let settings = self.settings();
        let req = TranslationRequest::new(text, &settings, locale, false, true);
        self.translator
            .translate_cancellable(&settings, &req, cancel)
    }
}

pub type CopyTextHandler = Box<dyn Fn(String, &mut App)>;
pub type ActionHandler = Box<dyn Fn(&mut App)>;
pub type SwitchProviderHandler = Rc<dyn Fn(TranslationProvider, &mut App) + 'static>;
pub type SwitchTargetLangHandler = Rc<dyn Fn(TranslationTargetLanguage, &mut App) + 'static>;

/// Visual and layout styling bundle for [`render_inline_translation_card`].
pub struct InlineTranslationCardStyle {
    pub active_target: TranslationTargetLanguage,
    pub locale: ResolvedLocale,
    pub theme: ThemeTokens,
    pub glass: GlassSettings,
    pub capture_excluded: bool,
    pub shadow_pad_logical: f32,
    pub card_bg: Hsla,
    pub card_border: Hsla,
    pub id_prefix: &'static str,
    pub drag_state: Option<SegmentedDragState>,
}

/// Callback bundle for the side-by-side translation pane inside `OcrResultWindowView`.
pub struct InlineTranslationActions {
    pub on_copy: CopyTextHandler,
    pub on_retry: ActionHandler,
    pub on_accept_consent: ActionHandler,
    pub on_open_settings: ActionHandler,
    pub on_switch_provider: SwitchProviderHandler,
    pub on_switch_target_lang: SwitchTargetLangHandler,
    pub on_close: ActionHandler,
}

/// Renders a full-height sibling Liquid Glass translation card beside the OCR text card without
/// touching the clipboard. Uses interactive draggable Tahoe Liquid Glass segmented controls and pill buttons.
pub fn render_inline_translation_card(
    state: &InlineTranslationState,
    style: InlineTranslationCardStyle,
    actions: InlineTranslationActions,
    cx: &mut App,
) -> Option<AnyElement> {
    let InlineTranslationCardStyle {
        active_target,
        locale,
        theme,
        glass,
        capture_excluded,
        shadow_pad_logical,
        card_bg,
        card_border,
        id_prefix,
        drag_state,
    } = style;
    let is_glass = glass.engine != GlassEngine::Solid;
    let text_primary: Hsla = theme.text_primary;
    let text_muted: Hsla = theme.text_secondary;

    let provider = match state {
        InlineTranslationState::Idle => return None,
        InlineTranslationState::Loading { provider, .. }
        | InlineTranslationState::NeedsConsent { provider }
        | InlineTranslationState::Translated { provider, .. }
        | InlineTranslationState::Error { provider, .. } => *provider,
    };

    let on_switch_provider = actions.on_switch_provider;
    let on_switch_target_lang = actions.on_switch_target_lang;
    let on_close = actions.on_close;

    let (title_text, title_color, title_icon_color, copy_payload) = match state {
        InlineTranslationState::Translated {
            text,
            target_lang_code,
            ..
        } => {
            let lang_name = localized_lang_name(target_lang_code, locale);
            (
                t_args(
                    locale,
                    TextKey::PreviewTranslatedTab,
                    &[("lang", &lang_name)],
                ),
                theme.success,
                theme.success,
                Some(text.clone()),
            )
        }
        _ => (
            t(locale, TextKey::CaptureActionTranslate).to_string(),
            text_primary,
            theme.accent,
            None,
        ),
    };

    let close_bg = if is_glass {
        theme.glass_btn_bg
    } else {
        gpui::transparent_black()
    };
    let close_rim = if is_glass {
        theme.glass_btn_rim
    } else {
        gpui::transparent_black()
    };
    let close_hover = if is_glass {
        theme.glass_btn_hover_bg
    } else {
        theme.row_hover_bg
    };

    let mut header_right = div().flex().items_center().gap(px(6.0)).flex_shrink_0();
    if let Some(copy_text) = copy_payload {
        let on_copy = actions.on_copy;
        header_right = header_right.child(glass_action_button(
            SharedString::from(format!("{id_prefix}-copy-trans")),
            t(locale, TextKey::CaptureCopyTranslation),
            GlassButtonTone::Accent,
            is_glass,
            Some(Icon::Copy),
            theme,
            move |_w, cx| on_copy(copy_text.clone(), cx),
        ));
    }
    header_right = header_right.child(
        div()
            .id(SharedString::from(format!("{id_prefix}-close-trans")))
            .w(px(24.0))
            .h(px(24.0))
            .rounded_full()
            .bg(close_bg)
            .border_1()
            .border_color(close_rim)
            .when(is_glass, |el| el.shadow(theme.control_lift_shadow()))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(move |s| s.bg(close_hover))
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                cx.stop_propagation();
                on_close(cx);
            })
            .tooltip(move |_w, cx| {
                simple_tooltip(t(locale, TextKey::CaptureCloseTranslation), theme, cx)
            })
            .child(icon(Icon::Close, 12.0, text_muted)),
    );

    let header = div()
        .flex_shrink_0()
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
                .text_size(px(12.0))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(title_color)
                .child(icon(Icon::Languages, 13.0, title_icon_color))
                .child(div().truncate().child(title_text)),
        )
        .child(header_right);

    let switcher_ctx = SwitcherGlassContext {
        locale,
        theme,
        glass,
        capture_excluded,
        shadow_pad_logical,
        id_prefix,
        drag_state,
    };
    let controls = div()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(render_provider_switcher_bar(
            provider,
            &switcher_ctx,
            on_switch_provider,
            cx,
        ))
        .child(render_target_lang_switcher_bar(
            active_target,
            &switcher_ctx,
            on_switch_target_lang,
            cx,
        ));

    let body = match state {
        InlineTranslationState::Idle => return None,
        InlineTranslationState::Loading {
            target_lang_code, ..
        } => {
            let label = if target_lang_code.is_empty() {
                t(locale, TextKey::CaptureTranslating).to_string()
            } else {
                let lang_name = localized_lang_name(target_lang_code, locale);
                t_args(locale, TextKey::PreviewTranslating, &[("lang", &lang_name)])
            };
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.0))
                .child(icon(Icon::Languages, 16.0, theme.accent))
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(text_muted)
                        .child(label),
                )
                .into_any_element()
        }
        InlineTranslationState::NeedsConsent { provider } => {
            let on_accept = actions.on_accept_consent;
            let prov_name = localized_provider_name(*provider, locale);
            let domain = provider.display_domain();
            div()
                .id(SharedString::from(format!("{id_prefix}-consent-scroll")))
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(text_primary)
                        .child(t(locale, TextKey::PreviewTranslateConsentTitle)),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .line_height(px(17.5))
                        .text_color(text_muted)
                        .child(t_args(
                            locale,
                            TextKey::PreviewTranslateConsentBody,
                            &[("provider", prov_name), ("domain", domain)],
                        )),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(6.0))
                        .pt(px(2.0))
                        .child(glass_action_button(
                            SharedString::from(format!("{id_prefix}-consent-ok")),
                            t(locale, TextKey::PreviewTranslateConsentAccept),
                            GlassButtonTone::Accent,
                            is_glass,
                            None,
                            theme,
                            move |_w, cx| on_accept(cx),
                        )),
                )
                .into_any_element()
        }
        InlineTranslationState::Error {
            message,
            needs_config,
            retryable,
            ..
        } => {
            let on_retry = actions.on_retry;
            let on_settings = actions.on_open_settings;
            let mut row = div().flex().flex_wrap().gap(px(6.0));
            if *needs_config {
                row = row.child(glass_action_button(
                    SharedString::from(format!("{id_prefix}-open-settings")),
                    t(locale, TextKey::PreviewTranslateOpenSettings),
                    GlassButtonTone::Accent,
                    is_glass,
                    Some(Icon::Settings),
                    theme,
                    move |_w, cx| on_settings(cx),
                ));
            }
            if *retryable {
                row = row.child(glass_action_button(
                    SharedString::from(format!("{id_prefix}-retry")),
                    t(locale, TextKey::PreviewTranslateRetry),
                    GlassButtonTone::Glass,
                    is_glass,
                    Some(Icon::Refresh),
                    theme,
                    move |_w, cx| on_retry(cx),
                ));
            }
            div()
                .id(SharedString::from(format!("{id_prefix}-err-scroll")))
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(7.0))
                        .p(px(9.0))
                        .rounded(px(8.0))
                        .bg(theme.danger_soft)
                        .child(div().pt(px(2.0)).child(icon(
                            Icon::AlertTriangle,
                            13.0,
                            theme.danger,
                        )))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(12.0))
                                .line_height(px(17.5))
                                .text_color(theme.danger)
                                .child(message.clone()),
                        ),
                )
                .child(row)
                .into_any_element()
        }
        InlineTranslationState::Translated { text, .. } => div()
            .id(SharedString::from(format!("{id_prefix}-trans-scroll")))
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_y_scroll()
            .px(px(4.0))
            .py(px(2.0))
            .text_size(px(12.5))
            .line_height(px(19.5))
            .text_color(text_primary)
            .child(text.clone())
            .into_any_element(),
    };

    Some(
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .rounded(px(RADIUS_CARD))
            .bg(card_bg)
            .border_1()
            .border_color(card_border)
            .p(px(12.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(header)
            .child(controls)
            .child(div().flex_shrink_0().w_full().h(px(1.0)).bg(theme.divider))
            .child(body)
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preflight_gates_enforce_offline_enabled_and_consent() {
        let mut cfg = TranslationSettings {
            offline_only: true,
            ..Default::default()
        };
        assert!(matches!(
            check_translation_preflight(&cfg, ResolvedLocale::EnUs),
            TranslationPreflight::OfflineBlocked(_)
        ));

        cfg.offline_only = false;
        cfg.enabled = false;
        assert!(matches!(
            check_translation_preflight(&cfg, ResolvedLocale::EnUs),
            TranslationPreflight::Disabled(_)
        ));

        cfg.enabled = true;
        cfg.consent_accepted = false;
        assert_eq!(
            check_translation_preflight(&cfg, ResolvedLocale::EnUs),
            TranslationPreflight::NeedsConsent {
                provider: TranslationProvider::Bing,
            }
        );

        cfg.consent_accepted = true;
        assert_eq!(
            check_translation_preflight(&cfg, ResolvedLocale::EnUs),
            TranslationPreflight::Ready
        );
    }

    #[test]
    fn shared_translator_syncs_settings_without_touching_clipboard() {
        let tr = SharedTranslator::new(
            FreeMachineTranslator::new(),
            TranslationSettings {
                enabled: false,
                ..Default::default()
            },
        );
        assert!(matches!(
            tr.preflight(ResolvedLocale::ZhCn),
            TranslationPreflight::Disabled(_)
        ));
        let next = TranslationSettings {
            enabled: true,
            provider: TranslationProvider::Google,
            consent_accepted: true,
            ..Default::default()
        };
        tr.sync_settings(next);
        assert_eq!(
            tr.preflight(ResolvedLocale::ZhCn),
            TranslationPreflight::Ready
        );
    }

    #[test]
    fn localized_lang_name_and_interpolated_labels_never_leak_placeholders() {
        let zh_label = t_args(
            ResolvedLocale::ZhCn,
            TextKey::PreviewTranslatedTab,
            &[("lang", &localized_lang_name("en-US", ResolvedLocale::ZhCn))],
        );
        assert!(!zh_label.contains("{lang}"), "got {zh_label}");

        let en_loading = t_args(
            ResolvedLocale::EnUs,
            TextKey::PreviewTranslating,
            &[("lang", &localized_lang_name("ja-JP", ResolvedLocale::EnUs))],
        );
        assert!(!en_loading.contains("{lang}"), "got {en_loading}");
    }

    #[test]
    fn initial_inline_state_resolves_synchronously_for_non_reentrant_ui_update() {
        let tr = SharedTranslator::new(
            FreeMachineTranslator::new(),
            TranslationSettings {
                offline_only: true,
                ..Default::default()
            },
        );
        let (st, should_spawn) = tr.initial_inline_state(ResolvedLocale::EnUs);
        assert!(!should_spawn);
        assert!(matches!(
            st,
            InlineTranslationState::Error {
                needs_config: false,
                retryable: false,
                ..
            }
        ));

        tr.sync_settings(TranslationSettings {
            enabled: true,
            provider: TranslationProvider::Bing,
            consent_accepted: false,
            ..Default::default()
        });
        let (st, should_spawn) = tr.initial_inline_state(ResolvedLocale::EnUs);
        assert!(!should_spawn);
        assert_eq!(
            st,
            InlineTranslationState::NeedsConsent {
                provider: TranslationProvider::Bing,
            }
        );

        tr.sync_settings(TranslationSettings {
            enabled: true,
            provider: TranslationProvider::Bing,
            consent_accepted: true,
            ..Default::default()
        });
        let (st, should_spawn) = tr.initial_inline_state(ResolvedLocale::EnUs);
        assert!(should_spawn);
        assert_eq!(
            st,
            InlineTranslationState::Loading {
                provider: TranslationProvider::Bing,
                target_lang_code: "en-US".to_string(),
            }
        );
    }
}
