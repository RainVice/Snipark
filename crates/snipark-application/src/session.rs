use std::collections::HashMap;

use uuid::Uuid;

use snipark_domain::{EntryId, TranslationProvider};
use snipark_translation::{TranslationError, TranslationResponse};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum TranslationViewState {
    #[default]
    Idle,
    NeedsConsent {
        provider: TranslationProvider,
    },
    NeedsSensitiveConfirm,
    Loading {
        request_id: String,
        provider: TranslationProvider,
        target_lang_code: String,
    },
    Translated {
        text: String,
        provider: TranslationProvider,
        target_lang_code: String,
    },
    Error {
        message: String,
        provider: TranslationProvider,
        retryable: bool,
    },
}

/// Manages panel-scoped ephemeral translation state:
/// - Unique `session_id` per panel open; invalidates all in-flight work on close.
/// - Guards against stale/out-of-order responses by checking `(session_id, entry_id, content_version, request_id)`.
/// - Never writes translations to SQLite history or alters original entries (doc/10-translation.md).
#[derive(Debug, Default)]
pub struct TranslationSession {
    session_id: String,
    active_entry_id: Option<EntryId>,
    active_content_version: u64,
    active_request_id: Option<String>,
    active_provider: TranslationProvider,
    state: TranslationViewState,
    /// Ephemeral per-session cache keyed by `(entry_id, content_version, provider, target_lang_code)`.
    cache: HashMap<(EntryId, u64, TranslationProvider, String), String>,
}

impl TranslationSession {
    pub fn new_open() -> Self {
        Self {
            session_id: Uuid::new_v4().to_string(),
            ..Default::default()
        }
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn state(&self) -> &TranslationViewState {
        &self.state
    }

    pub fn reset_for_panel_open(&mut self) {
        self.session_id = Uuid::new_v4().to_string();
        self.active_entry_id = None;
        self.active_content_version = 0;
        self.active_request_id = None;
        self.state = TranslationViewState::Idle;
        self.cache.clear();
    }

    pub fn close_session(&mut self) {
        self.reset_for_panel_open();
    }

    /// Switching the selected entry cancels any in-flight translation immediately (Q11).
    pub fn on_selection_changed(&mut self, entry_id: Option<EntryId>, content_version: u64) {
        if self.active_entry_id != entry_id || self.active_content_version != content_version {
            self.active_entry_id = entry_id;
            self.active_content_version = content_version;
            self.active_request_id = None;
            self.state = TranslationViewState::Idle;
        }
    }

    pub fn return_to_original(&mut self) {
        self.active_request_id = None;
        self.state = TranslationViewState::Idle;
    }

    pub fn lookup_cached(
        &self,
        entry_id: &EntryId,
        content_version: u64,
        provider: TranslationProvider,
        target_lang_code: &str,
    ) -> Option<&str> {
        self.cache
            .get(&(
                entry_id.clone(),
                content_version,
                provider,
                target_lang_code.to_string(),
            ))
            .map(String::as_str)
    }

    pub fn set_state(&mut self, state: TranslationViewState) {
        self.state = state;
    }

    pub fn begin_loading(
        &mut self,
        entry_id: EntryId,
        content_version: u64,
        request_id: String,
        provider: TranslationProvider,
        target_lang_code: String,
    ) {
        self.active_entry_id = Some(entry_id);
        self.active_content_version = content_version;
        self.active_request_id = Some(request_id.clone());
        self.active_provider = provider;
        self.state = TranslationViewState::Loading {
            request_id,
            provider,
            target_lang_code,
        };
    }

    /// Applies an async response ONLY if session, entry, content_version, and request_id all match.
    /// Returns `true` if applied, `false` if discarded as stale.
    pub fn apply_response_with<F>(
        &mut self,
        session_id: &str,
        entry_id: &EntryId,
        content_version: u64,
        request_id: &str,
        result: Result<TranslationResponse, TranslationError>,
        format_error: F,
    ) -> bool
    where
        F: FnOnce(&TranslationError) -> (String, bool),
    {
        if self.session_id != session_id
            || self.active_entry_id.as_ref() != Some(entry_id)
            || self.active_content_version != content_version
            || self.active_request_id.as_deref() != Some(request_id)
        {
            return false;
        }

        self.active_request_id = None;
        match result {
            Ok(resp) => {
                self.cache.insert(
                    (
                        entry_id.clone(),
                        content_version,
                        resp.provider,
                        resp.target_lang_code.clone(),
                    ),
                    resp.translated_text.clone(),
                );
                self.state = TranslationViewState::Translated {
                    text: resp.translated_text,
                    provider: resp.provider,
                    target_lang_code: resp.target_lang_code,
                };
            }
            Err(err) => {
                let (message, retryable) = format_error(&err);
                self.state = TranslationViewState::Error {
                    message,
                    provider: self.active_provider,
                    retryable,
                };
            }
        }
        true
    }

    pub fn apply_response(
        &mut self,
        session_id: &str,
        entry_id: &EntryId,
        content_version: u64,
        request_id: &str,
        result: Result<TranslationResponse, TranslationError>,
    ) -> bool {
        self.apply_response_with(
            session_id,
            entry_id,
            content_version,
            request_id,
            result,
            |err| {
                let retryable = matches!(
                    err,
                    TranslationError::Timeout
                        | TranslationError::RateLimited
                        | TranslationError::Network(_)
                        | TranslationError::ProviderError { .. }
                        | TranslationError::EmptyResponse
                );
                (err.to_string(), retryable)
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discards_stale_or_out_of_order_responses() {
        let mut session = TranslationSession::new_open();
        let sid = session.session_id().to_string();
        let e1 = EntryId("entry-1".into());
        let e2 = EntryId("entry-2".into());

        session.begin_loading(
            e1.clone(),
            1,
            "req-1".into(),
            TranslationProvider::Bing,
            "zh-CN".into(),
        );
        // User switches selection to e2 before req-1 arrives
        session.on_selection_changed(Some(e2.clone()), 1);

        let applied = session.apply_response(
            &sid,
            &e1,
            1,
            "req-1",
            Ok(TranslationResponse {
                request_id: "req-1".into(),
                provider: TranslationProvider::Bing,
                translated_text: "旧译文".into(),
                target_lang_code: "zh-CN".into(),
            }),
        );
        assert!(
            !applied,
            "stale response for previous entry must be discarded"
        );
        assert_eq!(session.state(), &TranslationViewState::Idle);
    }
}
