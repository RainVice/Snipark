use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
use url::Url;
use uuid::Uuid;

use snipark_domain::{ResolvedLocale, TranslationSettings};

pub const MAX_TRANSLATION_CHARS: usize = 16_000;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum TranslationError {
    #[error("online translation is disabled in strict offline mode")]
    OfflineModeBlocked,
    #[error("translation service is not configured")]
    NotConfigured,
    #[error("explicit confirmation required before sending sensitive entry")]
    SensitiveConfirmationRequired,
    #[error("first-use external transmission consent has not been accepted")]
    ConsentRequired,
    #[error("text exceeds maximum allowed length ({actual} > {limit} chars)")]
    TextTooLong { actual: usize, limit: usize },
    #[error("insecure endpoint URL (HTTPS is required for non-local hosts)")]
    InsecureEndpoint,
    #[error("invalid endpoint URL: {0}")]
    InvalidEndpoint(String),
    #[error("authentication failed (check API key)")]
    AuthFailed,
    #[error("rate limited by translation provider")]
    RateLimited,
    #[error("translation request timed out")]
    Timeout,
    #[error("network error: {0}")]
    Network(String),
    #[error("provider error ({status}): {detail}")]
    ProviderError { status: u16, detail: String },
    #[error("empty translation response")]
    EmptyResponse,
}

#[derive(Debug, Clone)]
pub struct TranslationRequest {
    pub request_id: String,
    pub text: String,
    pub target_lang_name: String,
    pub target_lang_code: String,
    pub is_sensitive: bool,
    pub sensitive_confirmed: bool,
}

impl TranslationRequest {
    pub fn new(
        text: impl Into<String>,
        settings: &TranslationSettings,
        ui_locale: ResolvedLocale,
        is_sensitive: bool,
        sensitive_confirmed: bool,
    ) -> Self {
        Self {
            request_id: Uuid::new_v4().to_string(),
            text: text.into(),
            target_lang_name: settings.target_language.resolve_name(ui_locale).to_string(),
            target_lang_code: settings.target_language.code(ui_locale).to_string(),
            is_sensitive,
            sensitive_confirmed,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranslationResponse {
    pub request_id: String,
    pub translated_text: String,
    pub target_lang_code: String,
}

#[derive(Debug, Serialize)]
struct ChatCompletionRequest<'a> {
    model: &'a str,
    temperature: f32,
    messages: Vec<ChatMessage<'a>>,
}

#[derive(Debug, Serialize)]
struct ChatMessage<'a> {
    role: &'a str,
    content: &'a str,
}

#[derive(Debug, Deserialize)]
struct ChatCompletionResponse {
    choices: Vec<ChatChoice>,
}

#[derive(Debug, Deserialize)]
struct ChatChoice {
    message: ChatChoiceMessage,
}

#[derive(Debug, Deserialize)]
struct ChatChoiceMessage {
    content: Option<String>,
}

#[derive(Debug, Clone)]
pub struct OpenAiCompatibleTranslator {
    agent: std::sync::Arc<std::sync::Mutex<Option<Agent>>>,
}

impl Default for OpenAiCompatibleTranslator {
    fn default() -> Self {
        Self::new()
    }
}

impl OpenAiCompatibleTranslator {
    pub fn new() -> Self {
        Self {
            agent: std::sync::Arc::new(std::sync::Mutex::new(None)),
        }
    }

    /// Drops the cached HTTP/TLS agent so idle background memory holds zero TLS pool buffers.
    pub fn release_idle_memory(&self) {
        if let Ok(mut slot) = self.agent.lock() {
            *slot = None;
        }
    }

    fn agent(&self) -> Agent {
        if let Ok(mut slot) = self.agent.lock() {
            if let Some(existing) = slot.as_ref() {
                return existing.clone();
            }
            let created = Self::build_agent();
            *slot = Some(created.clone());
            return created;
        }
        Self::build_agent()
    }

    fn build_agent() -> Agent {
        let tls = TlsConfig::builder()
            .provider(TlsProvider::NativeTls)
            .root_certs(RootCerts::PlatformVerifier)
            .build();
        Agent::config_builder()
            .tls_config(tls)
            .user_agent("Snipark/0.1")
            .http_status_as_error(false)
            .build()
            .new_agent()
    }

    pub fn resolve_chat_url(raw_endpoint: &str) -> Result<Url, TranslationError> {
        let trimmed = raw_endpoint.trim();
        if trimmed.is_empty() {
            return Err(TranslationError::NotConfigured);
        }
        let parsed =
            Url::parse(trimmed).map_err(|e| TranslationError::InvalidEndpoint(e.to_string()))?;

        let is_local = matches!(
            parsed.host_str(),
            Some("localhost" | "127.0.0.1" | "::1" | "[::1]")
        );
        match parsed.scheme() {
            "https" => {}
            "http" if is_local => {}
            _ => return Err(TranslationError::InsecureEndpoint),
        }

        let mut url_str = trimmed.trim_end_matches('/').to_string();
        if !url_str.ends_with("/chat/completions") {
            url_str.push_str("/chat/completions");
        }
        Url::parse(&url_str).map_err(|e| TranslationError::InvalidEndpoint(e.to_string()))
    }

    pub fn translate(
        &self,
        settings: &TranslationSettings,
        api_key: Option<&str>,
        req: &TranslationRequest,
    ) -> Result<TranslationResponse, TranslationError> {
        if settings.offline_only {
            return Err(TranslationError::OfflineModeBlocked);
        }
        if !settings.enabled || settings.endpoint_url.trim().is_empty() {
            return Err(TranslationError::NotConfigured);
        }
        if !settings.consent_accepted {
            return Err(TranslationError::ConsentRequired);
        }
        if req.is_sensitive && settings.require_sensitive_confirm && !req.sensitive_confirmed {
            return Err(TranslationError::SensitiveConfirmationRequired);
        }

        let char_len = req.text.chars().count();
        if char_len > MAX_TRANSLATION_CHARS {
            return Err(TranslationError::TextTooLong {
                actual: char_len,
                limit: MAX_TRANSLATION_CHARS,
            });
        }

        self.send_request(settings, api_key, req)
    }

    /// Tests connectivity strictly with synthetic text (`"Hello, Snipark!"`), respecting `offline_only`.
    pub fn test_connection(
        &self,
        settings: &TranslationSettings,
        api_key: Option<&str>,
        ui_locale: ResolvedLocale,
    ) -> Result<TranslationResponse, TranslationError> {
        if settings.offline_only {
            return Err(TranslationError::OfflineModeBlocked);
        }
        if settings.endpoint_url.trim().is_empty() {
            return Err(TranslationError::NotConfigured);
        }

        let req = TranslationRequest {
            request_id: Uuid::new_v4().to_string(),
            text: "Hello, Snipark!".to_string(),
            target_lang_name: settings.target_language.resolve_name(ui_locale).to_string(),
            target_lang_code: settings.target_language.code(ui_locale).to_string(),
            is_sensitive: false,
            sensitive_confirmed: true,
        };
        self.send_request(settings, api_key, &req)
    }

    fn send_request(
        &self,
        settings: &TranslationSettings,
        api_key: Option<&str>,
        req: &TranslationRequest,
    ) -> Result<TranslationResponse, TranslationError> {
        let url = Self::resolve_chat_url(&settings.endpoint_url)?;
        let system_prompt = format!(
            "You are a precise translator. Translate the user text into {}. Preserve line breaks and code formatting. Return ONLY the translated plain text with no commentary.",
            req.target_lang_name
        );
        let model = if settings.model.trim().is_empty() {
            "gpt-4o-mini"
        } else {
            settings.model.trim()
        };
        let timeout = Duration::from_secs(settings.timeout_secs.clamp(3, 120));
        let bearer_key = api_key.map(str::trim).filter(|k| !k.is_empty());

        let body = ChatCompletionRequest {
            model,
            temperature: 0.1,
            messages: vec![
                ChatMessage {
                    role: "system",
                    content: &system_prompt,
                },
                ChatMessage {
                    role: "user",
                    content: &req.text,
                },
            ],
        };

        let mut builder = self
            .agent()
            .post(url.as_str())
            .config()
            .timeout_global(Some(timeout))
            .build();
        if let Some(key) = bearer_key {
            builder = builder.header("Authorization", format!("Bearer {key}"));
        }

        let mut resp = builder.send_json(&body).map_err(|err| match err {
            ureq::Error::Timeout(_) => TranslationError::Timeout,
            other => TranslationError::Network(other.to_string()),
        })?;

        let status = resp.status().as_u16();
        if status == 401 || status == 403 {
            return Err(TranslationError::AuthFailed);
        }
        if status == 429 {
            return Err(TranslationError::RateLimited);
        }
        if !resp.status().is_success() {
            let raw = resp.body_mut().read_to_string().unwrap_or_default();
            let truncated: String = raw.chars().take(200).collect();
            return Err(TranslationError::ProviderError {
                status,
                detail: truncated,
            });
        }

        let parsed: ChatCompletionResponse = resp
            .body_mut()
            .read_json()
            .map_err(|e| TranslationError::Network(e.to_string()))?;

        let content = parsed
            .choices
            .into_iter()
            .next()
            .and_then(|c| c.message.content)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .ok_or(TranslationError::EmptyResponse)?;

        Ok(TranslationResponse {
            request_id: req.request_id.clone(),
            translated_text: content,
            target_lang_code: req.target_lang_code.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    #[test]
    fn enforces_offline_sensitive_and_https_gates() {
        let translator = OpenAiCompatibleTranslator::new();
        let mut settings = TranslationSettings {
            enabled: true,
            offline_only: true,
            endpoint_url: "https://api.example.com/v1".into(),
            consent_accepted: true,
            ..Default::default()
        };

        let req = TranslationRequest::new("hello", &settings, ResolvedLocale::ZhCn, false, false);
        assert_eq!(
            translator.translate(&settings, Some("sk-test"), &req),
            Err(TranslationError::OfflineModeBlocked)
        );

        settings.offline_only = false;
        let sensitive_req =
            TranslationRequest::new("secret-pass", &settings, ResolvedLocale::ZhCn, true, false);
        assert_eq!(
            translator.translate(&settings, Some("sk-test"), &sensitive_req),
            Err(TranslationError::SensitiveConfirmationRequired)
        );

        settings.endpoint_url = "http://remote.example.com/v1".into();
        let plain_req =
            TranslationRequest::new("hello", &settings, ResolvedLocale::ZhCn, false, false);
        assert_eq!(
            translator.translate(&settings, Some("sk-test"), &plain_req),
            Err(TranslationError::InsecureEndpoint)
        );
    }

    async fn spawn_mock_http_server(
        status_line: &'static str,
        content_type: &'static str,
        body: &'static str,
    ) -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            // Drain full HTTP headers + Content-Length body before responding/closing
            // so Windows Winsock never emits TCP RST (WSAECONNABORTED / os error 10053)
            // due to unread request body bytes remaining in the receive buffer.
            let mut req_buf = Vec::with_capacity(2048);
            let mut chunk = [0u8; 1024];
            let mut header_end: Option<usize> = None;
            let mut content_length: usize = 0;
            loop {
                let n = match sock.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                req_buf.extend_from_slice(&chunk[..n]);
                if header_end.is_none()
                    && let Some(pos) = req_buf.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    let end = pos + 4;
                    let headers = String::from_utf8_lossy(&req_buf[..pos]);
                    for line in headers.lines() {
                        if let Some((name, val)) = line.split_once(':')
                            && name.trim().eq_ignore_ascii_case("content-length")
                        {
                            content_length = val.trim().parse().unwrap_or(0);
                        }
                    }
                    header_end = Some(end);
                }
                if let Some(end) = header_end
                    && req_buf.len() >= end + content_length
                {
                    break;
                }
            }

            let resp = format!(
                "HTTP/1.1 {status_line}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            let _ = sock.flush().await;
            let _ = sock.shutdown().await;
        });
        (addr, server)
    }

    #[tokio::test]
    async fn translates_against_local_mock_openai_endpoint() {
        let (addr, server) = spawn_mock_http_server(
            "200 OK",
            "application/json",
            r#"{"choices":[{"message":{"content":"你好，Snipark"}}]}"#,
        )
        .await;

        let translator = OpenAiCompatibleTranslator::new();
        let settings = TranslationSettings {
            enabled: true,
            offline_only: false,
            endpoint_url: format!("http://{addr}/v1"),
            consent_accepted: true,
            ..Default::default()
        };
        let req = TranslationRequest::new(
            "Hello, Snipark",
            &settings,
            ResolvedLocale::ZhCn,
            false,
            false,
        );
        let expected_id = req.request_id.clone();
        let res = tokio::task::spawn_blocking(move || {
            translator.translate(&settings, Some("sk-local"), &req)
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(res.translated_text, "你好，Snipark");
        assert_eq!(res.request_id, expected_id);
        let _ = server.await;
    }

    #[tokio::test]
    async fn maps_http_error_statuses_correctly() {
        async fn serve_status(status_line: &'static str, body: &'static str) -> TranslationError {
            let (addr, server) = spawn_mock_http_server(status_line, "text/plain", body).await;

            let translator = OpenAiCompatibleTranslator::new();
            let settings = TranslationSettings {
                enabled: true,
                offline_only: false,
                endpoint_url: format!("http://{addr}/v1"),
                consent_accepted: true,
                ..Default::default()
            };
            let req =
                TranslationRequest::new("hello", &settings, ResolvedLocale::EnUs, false, false);
            let err = tokio::task::spawn_blocking(move || {
                translator.translate(&settings, Some("sk-local"), &req)
            })
            .await
            .unwrap()
            .unwrap_err();
            let _ = server.await;
            err
        }

        assert_eq!(
            serve_status("401 Unauthorized", "bad key").await,
            TranslationError::AuthFailed
        );
        assert_eq!(
            serve_status("429 Too Many Requests", "slow down").await,
            TranslationError::RateLimited
        );
        assert_eq!(
            serve_status("500 Internal Server Error", "upstream boom").await,
            TranslationError::ProviderError {
                status: 500,
                detail: "upstream boom".to_string()
            }
        );
    }
}
