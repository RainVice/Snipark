use std::rc::Rc;
use std::sync::Mutex;

use gpui::{AnyElement, App, Hsla, MouseButton, SharedString, div, prelude::*, px};
use snipark_domain::{ResolvedLocale, TranslationProvider, TranslationSettings};
use snipark_i18n::{TextKey, t, t_args};
use snipark_translation::{
    FreeMachineTranslator, TranslationError, TranslationRequest, TranslationResponse,
};

use crate::shared::icons::{Icon, icon};
use crate::shared::theme::ThemeTokens;

/// Shared preflight gate outcome reused by both Clipboard Preview and Capture/Pin OCR translation.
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
        TranslationProvider::Bilibili => t(locale, TextKey::TranslationProviderBilibili),
        TranslationProvider::Bing => t(locale, TextKey::TranslationProviderBing),
        TranslationProvider::Google => t(locale, TextKey::TranslationProviderGoogle),
        TranslationProvider::MyMemory => t(locale, TextKey::TranslationProviderMyMemory),
    }
}

/// Compact pill bar allowing users to switch free keyless translation providers in-place
/// (shared between Clipboard Preview Bubble and OCR Result Window inline translation card).
pub fn render_provider_switcher_bar(
    active: TranslationProvider,
    locale: ResolvedLocale,
    theme: ThemeTokens,
    id_prefix: &'static str,
    on_select: SwitchProviderHandler,
) -> AnyElement {
    let mut row = div().flex().flex_wrap().items_center().gap(px(4.0));
    for provider in TranslationProvider::ALL {
        let is_active = provider == active;
        let cb = Rc::clone(&on_select);
        let label = localized_provider_name(provider, locale);
        let pill = div()
            .id(SharedString::from(format!("{id_prefix}-prov-{provider:?}")))
            .cursor_pointer()
            .px(px(7.0))
            .py(px(2.5))
            .rounded_full()
            .text_size(px(10.0))
            .font_weight(if is_active {
                gpui::FontWeight::SEMIBOLD
            } else {
                gpui::FontWeight::MEDIUM
            })
            .bg(if is_active {
                theme.accent_solid
            } else {
                theme.chip_bg
            })
            .text_color(if is_active {
                theme.text_on_accent
            } else {
                theme.text_secondary
            })
            .hover(move |s| {
                if is_active {
                    s.opacity(0.92)
                } else {
                    s.bg(theme.row_hover_bg).text_color(theme.text_primary)
                }
            })
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                cx.stop_propagation();
                cb(provider, cx);
            })
            .child(label);
        row = row.child(pill);
    }
    row.into_any_element()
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
        TranslationError::Timeout
        | TranslationError::Network(_)
        | TranslationError::RateLimited
        | TranslationError::ProviderError { .. }
        | TranslationError::EmptyResponse => (err.to_string(), false, true),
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

    /// Runs a blocking translation request on a background thread without touching the clipboard.
    pub fn translate_blocking(
        &self,
        text: String,
        locale: ResolvedLocale,
    ) -> Result<TranslationResponse, TranslationError> {
        let settings = self.settings();
        let req = TranslationRequest::new(text, &settings, locale, false, true);
        self.translator.translate(&settings, &req)
    }
}

pub type CopyTextHandler = Box<dyn Fn(String, &mut App)>;
pub type ActionHandler = Box<dyn Fn(&mut App)>;
pub type SwitchProviderHandler = Rc<dyn Fn(TranslationProvider, &mut App) + 'static>;

/// Callback bundle for the shared inline translation card (`OCR Result Window`).
pub struct InlineTranslationActions {
    pub on_copy: CopyTextHandler,
    pub on_retry: ActionHandler,
    pub on_accept_consent: ActionHandler,
    pub on_open_settings: ActionHandler,
    pub on_switch_provider: SwitchProviderHandler,
}

/// Renders an inline translation card directly inside an OCR drawer without touching the clipboard.
/// Guarantees WCAG AA contrast, interactive hover states, and in-place provider switching.
pub fn render_inline_translation_card(
    state: &InlineTranslationState,
    locale: ResolvedLocale,
    dark_surface: bool,
    id_prefix: &'static str,
    actions: InlineTranslationActions,
) -> Option<AnyElement> {
    let theme = if dark_surface {
        ThemeTokens::dark()
    } else {
        ThemeTokens::light()
    };
    let card_bg: Hsla = if dark_surface {
        gpui::rgba(0xFFFFFF10).into()
    } else {
        gpui::rgba(0x0F172A0A).into()
    };
    let border: Hsla = theme.border;
    let text_primary: Hsla = theme.text_primary;
    let text_muted: Hsla = theme.text_secondary;
    let accent_btn_bg: Hsla = theme.accent_solid;
    let secondary_btn_bg: Hsla = theme.chip_bg;
    let secondary_btn_hover: Hsla = theme.row_hover_bg;

    let on_switch = actions.on_switch_provider;

    let body = match state {
        InlineTranslationState::Idle => return None,
        InlineTranslationState::Loading {
            provider,
            target_lang_code,
        } => {
            let label = if target_lang_code.is_empty() {
                t(locale, TextKey::CaptureTranslating).to_string()
            } else {
                let lang_name = localized_lang_name(target_lang_code, locale);
                t_args(locale, TextKey::PreviewTranslating, &[("lang", &lang_name)])
            };
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(render_provider_switcher_bar(
                    *provider, locale, theme, id_prefix, on_switch,
                ))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .text_size(px(11.5))
                        .text_color(text_muted)
                        .child(icon(Icon::Languages, 12.5, theme.accent))
                        .child(label),
                )
        }
        InlineTranslationState::NeedsConsent { provider } => {
            let on_accept = actions.on_accept_consent;
            let prov_name = localized_provider_name(*provider, locale);
            let domain = provider.display_domain();
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(render_provider_switcher_bar(
                    *provider, locale, theme, id_prefix, on_switch,
                ))
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(text_primary)
                        .child(t(locale, TextKey::PreviewTranslateConsentTitle)),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .line_height(px(16.0))
                        .text_color(text_muted)
                        .child(t_args(
                            locale,
                            TextKey::PreviewTranslateConsentBody,
                            &[("provider", prov_name), ("domain", domain)],
                        )),
                )
                .child(
                    div().flex().gap(px(6.0)).child(
                        div()
                            .id(SharedString::from(format!("{id_prefix}-consent-ok")))
                            .px(px(10.0))
                            .py(px(4.5))
                            .rounded(px(6.0))
                            .bg(accent_btn_bg)
                            .hover(|s| s.opacity(0.90))
                            .text_size(px(11.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.text_on_accent)
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                cx.stop_propagation();
                                on_accept(cx);
                            })
                            .child(t(locale, TextKey::PreviewTranslateConsentAccept)),
                    ),
                )
        }
        InlineTranslationState::Error {
            message,
            provider,
            needs_config,
            retryable,
        } => {
            let on_retry = actions.on_retry;
            let on_settings = actions.on_open_settings;
            let mut row = div().flex().flex_wrap().gap(px(6.0));
            if *needs_config {
                row = row.child(
                    div()
                        .id(SharedString::from(format!("{id_prefix}-open-settings")))
                        .px(px(10.0))
                        .py(px(4.5))
                        .rounded(px(6.0))
                        .bg(accent_btn_bg)
                        .hover(|s| s.opacity(0.90))
                        .text_size(px(11.0))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme.text_on_accent)
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            cx.stop_propagation();
                            on_settings(cx);
                        })
                        .child(t(locale, TextKey::PreviewTranslateOpenSettings)),
                );
            }
            if *retryable {
                row = row.child(
                    div()
                        .id(SharedString::from(format!("{id_prefix}-retry")))
                        .px(px(10.0))
                        .py(px(4.5))
                        .rounded(px(6.0))
                        .bg(secondary_btn_bg)
                        .border_1()
                        .border_color(border)
                        .hover(move |s| s.bg(secondary_btn_hover))
                        .text_size(px(11.0))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(text_primary)
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            cx.stop_propagation();
                            on_retry(cx);
                        })
                        .child(t(locale, TextKey::PreviewTranslateRetry)),
                );
            }
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(render_provider_switcher_bar(
                    *provider, locale, theme, id_prefix, on_switch,
                ))
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(6.0))
                        .p(px(7.0))
                        .rounded(px(7.0))
                        .bg(theme.danger_soft)
                        .child(div().pt(px(1.5)).child(icon(
                            Icon::AlertTriangle,
                            12.5,
                            theme.danger,
                        )))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(11.5))
                                .line_height(px(16.0))
                                .text_color(theme.danger)
                                .child(message.clone()),
                        ),
                )
                .child(row)
        }
        InlineTranslationState::Translated {
            text,
            provider,
            target_lang_code,
        } => {
            let on_copy = actions.on_copy;
            let copy_text = text.clone();
            let lang_name = localized_lang_name(target_lang_code, locale);
            let header_label = t_args(
                locale,
                TextKey::PreviewTranslatedTab,
                &[("lang", &lang_name)],
            );
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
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
                                .gap(px(5.0))
                                .min_w_0()
                                .text_size(px(11.0))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.success)
                                .child(icon(Icon::Languages, 11.5, theme.success))
                                .child(div().truncate().child(header_label)),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("{id_prefix}-copy-trans")))
                                .flex_shrink_0()
                                .px(px(8.0))
                                .py(px(3.0))
                                .rounded(px(5.0))
                                .bg(accent_btn_bg)
                                .hover(|s| s.opacity(0.90))
                                .text_size(px(10.5))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.text_on_accent)
                                .cursor_pointer()
                                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                    cx.stop_propagation();
                                    on_copy(copy_text.clone(), cx);
                                })
                                .child(t(locale, TextKey::CaptureCopyTranslation)),
                        ),
                )
                .child(render_provider_switcher_bar(
                    *provider, locale, theme, id_prefix, on_switch,
                ))
                .child(
                    div()
                        .id(SharedString::from(format!("{id_prefix}-trans-scroll")))
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .max_h(px(140.0))
                        .overflow_y_scroll()
                        .text_size(px(12.0))
                        .line_height(px(18.0))
                        .text_color(text_primary)
                        .child(text.clone()),
                )
        }
    };

    Some(
        div()
            .w_full()
            .min_w_0()
            .rounded(px(8.0))
            .bg(card_bg)
            .border_1()
            .border_color(border)
            .p(px(8.0))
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
                provider: TranslationProvider::Bilibili,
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
