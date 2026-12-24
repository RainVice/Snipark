use std::sync::{Arc, Mutex};

use snipark_domain::{ResolvedLocale, TranslationSettings};
use snipark_i18n::{TextKey, t};
use snipark_storage::{SecretStore, secrets::TRANSLATION_API_KEY_ACCOUNT};
use snipark_translation::{
    OpenAiCompatibleTranslator, TranslationError, TranslationRequest, TranslationResponse,
};

/// Shared preflight gate outcome reused by both Clipboard Preview and Capture/Pin OCR translation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TranslationPreflight {
    Ready,
    OfflineBlocked(String),
    NotConfigured(String),
    NeedsConsent { endpoint: String },
}

/// Evaluates offline/configuration/consent gates in a single place so Clipboard and Capture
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
    if !settings.enabled || settings.endpoint_url.trim().is_empty() {
        return TranslationPreflight::NotConfigured(
            t(locale, TextKey::PreviewTranslateNotConfigured).to_string(),
        );
    }
    if !settings.consent_accepted {
        return TranslationPreflight::NeedsConsent {
            endpoint: settings.endpoint_url.clone(),
        };
    }
    TranslationPreflight::Ready
}

/// UI state for lightweight inline translation panels (e.g. Screenshot Overlay & Pin Window OCR).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum InlineTranslationState {
    #[default]
    Idle,
    Loading,
    NeedsConsent {
        endpoint: String,
    },
    Translated {
        text: String,
        target_lang_code: String,
    },
    Error {
        message: String,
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
        TranslationError::NotConfigured => (
            t(locale, TextKey::PreviewTranslateNotConfigured).to_string(),
            true,
            false,
        ),
        TranslationError::AuthFailed
        | TranslationError::InvalidEndpoint(_)
        | TranslationError::InsecureEndpoint => (err.to_string(), true, false),
        TranslationError::Timeout
        | TranslationError::Network(_)
        | TranslationError::RateLimited
        | TranslationError::ProviderError { .. } => (err.to_string(), false, true),
        other => (other.to_string(), false, false),
    }
}

/// Decoupled, reusable translation executor shared by Capture/Pin OCR and host coordinators.
/// Never touches clipboard history, OS clipboard, or `WorkspaceModel`.
pub struct SharedTranslator {
    translator: OpenAiCompatibleTranslator,
    secrets: Arc<dyn SecretStore>,
    settings: Mutex<TranslationSettings>,
}

impl SharedTranslator {
    pub fn new(
        translator: OpenAiCompatibleTranslator,
        secrets: Arc<dyn SecretStore>,
        initial_settings: TranslationSettings,
    ) -> Self {
        Self {
            translator,
            secrets,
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
        match self.preflight(locale) {
            TranslationPreflight::OfflineBlocked(message) => (
                InlineTranslationState::Error {
                    message,
                    needs_config: false,
                    retryable: false,
                },
                false,
            ),
            TranslationPreflight::NotConfigured(message) => (
                InlineTranslationState::Error {
                    message,
                    needs_config: true,
                    retryable: false,
                },
                false,
            ),
            TranslationPreflight::NeedsConsent { endpoint } => {
                (InlineTranslationState::NeedsConsent { endpoint }, false)
            }
            TranslationPreflight::Ready => (InlineTranslationState::Loading, true),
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
        let api_key = self
            .secrets
            .get_secret(TRANSLATION_API_KEY_ACCOUNT)
            .ok()
            .flatten();
        self.translator
            .translate(&settings, api_key.as_deref(), &req)
    }
}

pub type CopyTextHandler = Box<dyn Fn(String, &mut gpui::App)>;
pub type ActionHandler = Box<dyn Fn(&mut gpui::App)>;

/// Callback bundle for the shared inline translation card (`Overlay` & `Pin` OCR panels).
pub struct InlineTranslationActions {
    pub on_copy: CopyTextHandler,
    pub on_retry: ActionHandler,
    pub on_accept_consent: ActionHandler,
    pub on_open_settings: ActionHandler,
}

/// Renders an inline translation card directly inside an OCR drawer without touching the clipboard.
pub fn render_inline_translation_card(
    state: &InlineTranslationState,
    locale: ResolvedLocale,
    dark_surface: bool,
    id_prefix: &'static str,
    actions: InlineTranslationActions,
) -> Option<gpui::AnyElement> {
    use gpui::{div, prelude::*, px, rgb, rgba};
    use snipark_i18n::t_args;

    let card_bg = if dark_surface {
        rgba(0xFFFFFF12)
    } else {
        rgba(0x0000000A)
    };
    let border_col = if dark_surface {
        rgba(0xFFFFFF22)
    } else {
        rgba(0x00000018)
    };
    let primary = if dark_surface {
        rgb(0xF9FAFB)
    } else {
        rgb(0x111827)
    };
    let secondary = if dark_surface {
        rgb(0x9CA3AF)
    } else {
        rgb(0x4B5563)
    };

    let body = match state {
        InlineTranslationState::Idle => return None,
        InlineTranslationState::Loading => div()
            .text_size(px(12.0))
            .text_color(secondary)
            .child(t(locale, TextKey::PreviewTranslating))
            .into_any_element(),
        InlineTranslationState::NeedsConsent { endpoint } => {
            let on_accept = actions.on_accept_consent;
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(primary)
                        .child(t(locale, TextKey::PreviewTranslateConsentTitle)),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(secondary)
                        .child(t_args(
                            locale,
                            TextKey::PreviewTranslateConsentBody,
                            &[("endpoint", endpoint)],
                        )),
                )
                .child(
                    div()
                        .id((id_prefix, 1usize))
                        .px(px(9.0))
                        .py(px(4.0))
                        .rounded(px(5.0))
                        .bg(rgb(0x2563EB))
                        .text_size(px(11.0))
                        .text_color(rgb(0xFFFFFF))
                        .cursor_pointer()
                        .on_click(move |_, _, cx| (on_accept)(cx))
                        .child(t(locale, TextKey::PreviewTranslateConsentAccept)),
                )
                .into_any_element()
        }
        InlineTranslationState::Error {
            message,
            needs_config,
            retryable,
        } => {
            let mut row = div().flex().items_center().gap(px(6.0));
            if *needs_config {
                let on_settings = actions.on_open_settings;
                row = row.child(
                    div()
                        .id((id_prefix, 2usize))
                        .px(px(8.0))
                        .py(px(3.0))
                        .rounded(px(5.0))
                        .bg(rgb(0x2563EB))
                        .text_size(px(11.0))
                        .text_color(rgb(0xFFFFFF))
                        .cursor_pointer()
                        .on_click(move |_, _, cx| (on_settings)(cx))
                        .child(t(locale, TextKey::PreviewTranslateOpenSettings)),
                );
            }
            if *retryable {
                let on_retry = actions.on_retry;
                row = row.child(
                    div()
                        .id((id_prefix, 3usize))
                        .px(px(8.0))
                        .py(px(3.0))
                        .rounded(px(5.0))
                        .bg(rgba(0xFFFFFF22))
                        .text_size(px(11.0))
                        .text_color(primary)
                        .cursor_pointer()
                        .on_click(move |_, _, cx| (on_retry)(cx))
                        .child(t(locale, TextKey::PreviewTranslateRetry)),
                );
            }
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(rgb(0xF87171))
                        .child(message.clone()),
                )
                .child(row)
                .into_any_element()
        }
        InlineTranslationState::Translated {
            text,
            target_lang_code,
        } => {
            let copy_text = text.clone();
            let on_copy = actions.on_copy;
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(secondary)
                                .child(format!(
                                    "{} · {}",
                                    t(locale, TextKey::PreviewTranslatedTab),
                                    target_lang_code
                                )),
                        )
                        .child(
                            div()
                                .id((id_prefix, 4usize))
                                .px(px(7.0))
                                .py(px(2.0))
                                .rounded(px(4.0))
                                .bg(rgb(0x2563EB))
                                .text_size(px(10.5))
                                .text_color(rgb(0xFFFFFF))
                                .cursor_pointer()
                                .on_click(move |_, _, cx| (on_copy)(copy_text.clone(), cx))
                                .child(t(locale, TextKey::CaptureCopyTranslation)),
                        ),
                )
                .child(
                    div()
                        .id((id_prefix, 5usize))
                        .max_h(px(120.0))
                        .overflow_y_scroll()
                        .text_size(px(12.0))
                        .text_color(primary)
                        .child(text.clone()),
                )
                .into_any_element()
        }
    };

    Some(
        div()
            .w_full()
            .rounded(px(7.0))
            .bg(card_bg)
            .border_1()
            .border_color(border_col)
            .p(px(8.0))
            .child(body)
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use snipark_storage::MemorySecretStore;

    #[test]
    fn preflight_gates_enforce_offline_config_and_consent() {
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
            TranslationPreflight::NotConfigured(_)
        ));

        cfg.enabled = true;
        cfg.endpoint_url = "https://api.example.com/v1".into();
        cfg.consent_accepted = false;
        assert!(matches!(
            check_translation_preflight(&cfg, ResolvedLocale::EnUs),
            TranslationPreflight::NeedsConsent { .. }
        ));

        cfg.consent_accepted = true;
        assert_eq!(
            check_translation_preflight(&cfg, ResolvedLocale::EnUs),
            TranslationPreflight::Ready
        );
    }

    #[test]
    fn shared_translator_syncs_settings_without_touching_clipboard() {
        let tr = SharedTranslator::new(
            OpenAiCompatibleTranslator::new(),
            Arc::new(MemorySecretStore::default()),
            TranslationSettings::default(),
        );
        assert!(matches!(
            tr.preflight(ResolvedLocale::ZhCn),
            TranslationPreflight::NotConfigured(_)
        ));
        let next = TranslationSettings {
            enabled: true,
            endpoint_url: "https://api.example.com/v1".into(),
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
    fn initial_inline_state_resolves_synchronously_for_non_reentrant_ui_update() {
        let tr = SharedTranslator::new(
            OpenAiCompatibleTranslator::new(),
            Arc::new(MemorySecretStore::default()),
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
            endpoint_url: "https://api.example.com/v1".into(),
            consent_accepted: false,
            ..Default::default()
        });
        let (st, should_spawn) = tr.initial_inline_state(ResolvedLocale::EnUs);
        assert!(!should_spawn);
        assert!(matches!(st, InlineTranslationState::NeedsConsent { .. }));

        tr.sync_settings(TranslationSettings {
            enabled: true,
            endpoint_url: "https://api.example.com/v1".into(),
            consent_accepted: true,
            ..Default::default()
        });
        let (st, should_spawn) = tr.initial_inline_state(ResolvedLocale::EnUs);
        assert!(should_spawn);
        assert_eq!(st, InlineTranslationState::Loading);
    }
}
