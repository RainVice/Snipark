use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::Value;
use thiserror::Error;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
use ureq::{Agent, ResponseExt};
use url::form_urlencoded;
use uuid::Uuid;

use snipark_domain::{ResolvedLocale, TranslationProvider, TranslationSettings};

pub const MAX_TRANSLATION_CHARS: usize = 16_000;

const BING_PRIMARY_ORIGIN: &str = "https://cn.bing.com";
const BING_FALLBACK_ORIGIN: &str = "https://www.bing.com";
const BROWSER_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

const GOOGLE_CLIENTS5_URL: &str = "https://clients5.google.com/translate_a/t";
const GOOGLE_GTX_URL: &str = "https://translate.googleapis.com/translate_a/single";
const MYMEMORY_GET_URL: &str = "https://api.mymemory.translated.net/get";
const MYMEMORY_MAX_CHUNK_BYTES: usize = 450;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum TranslationError {
    #[error("online translation is disabled in strict offline mode")]
    OfflineModeBlocked,
    #[error("translation is disabled in Settings")]
    Disabled,
    #[error("explicit confirmation required before sending sensitive entry")]
    SensitiveConfirmationRequired,
    #[error("first-use external transmission consent has not been accepted")]
    ConsentRequired,
    #[error("text exceeds maximum allowed length ({actual} > {limit} chars)")]
    TextTooLong { actual: usize, limit: usize },
    #[error("rate limited by translation provider")]
    RateLimited,
    #[error("translation request timed out")]
    Timeout,
    #[error("translation request was cancelled")]
    Cancelled,
    #[error("network error: {0}")]
    Network(String),
    #[error("provider error ({status}): {detail}")]
    ProviderError { status: u16, detail: String },
    #[error("empty translation response")]
    EmptyResponse,
}

fn check_cancelled(cancel: Option<&AtomicBool>) -> Result<(), TranslationError> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        return Err(TranslationError::Cancelled);
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct TranslationRequest {
    pub request_id: String,
    pub text: String,
    pub provider: TranslationProvider,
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
            provider: settings.provider,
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
    pub provider: TranslationProvider,
    pub translated_text: String,
    pub target_lang_code: String,
}

#[derive(Debug, Clone)]
struct BingSessionToken {
    origin: String,
    ig: String,
    iid: String,
    key: String,
    token: String,
    cookie_header: String,
    expires_at: Instant,
}

#[derive(Debug, Deserialize)]
struct MyMemoryResponse {
    #[serde(rename = "responseStatus")]
    response_status: Value,
    #[serde(rename = "responseDetails")]
    response_details: Option<String>,
    #[serde(rename = "responseData")]
    response_data: Option<MyMemoryData>,
}

#[derive(Debug, Deserialize)]
struct MyMemoryData {
    #[serde(rename = "translatedText")]
    translated_text: Option<String>,
}

/// Unified zero-key, free machine translation client supporting Bing Web, Google (`gtx`),
/// and MyMemory without any API keys or user-configured AI endpoints.
#[derive(Debug, Clone)]
pub struct FreeMachineTranslator {
    agent: Arc<Mutex<Option<Agent>>>,
    bing_token: Arc<Mutex<Option<BingSessionToken>>>,
}

impl Default for FreeMachineTranslator {
    fn default() -> Self {
        Self::new()
    }
}

impl FreeMachineTranslator {
    pub fn new() -> Self {
        Self {
            agent: Arc::new(Mutex::new(None)),
            bing_token: Arc::new(Mutex::new(None)),
        }
    }

    /// Drops the cached HTTP/TLS agent and Bing session token so idle memory stays minimal.
    pub fn release_idle_memory(&self) {
        if let Ok(mut slot) = self.agent.lock() {
            *slot = None;
        }
        if let Ok(mut tok) = self.bing_token.lock() {
            *tok = None;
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
            .user_agent(BROWSER_USER_AGENT)
            .http_status_as_error(false)
            .build()
            .new_agent()
    }

    pub fn translate(
        &self,
        settings: &TranslationSettings,
        req: &TranslationRequest,
    ) -> Result<TranslationResponse, TranslationError> {
        self.translate_with_override(settings, req, None, None)
    }

    pub fn translate_cancellable(
        &self,
        settings: &TranslationSettings,
        req: &TranslationRequest,
        cancel: &AtomicBool,
    ) -> Result<TranslationResponse, TranslationError> {
        self.translate_with_override(settings, req, None, Some(cancel))
    }

    /// Tests connectivity strictly with synthetic text (`"Hello, Snipark!"`), respecting `offline_only`.
    pub fn test_connection(
        &self,
        settings: &TranslationSettings,
        ui_locale: ResolvedLocale,
    ) -> Result<TranslationResponse, TranslationError> {
        if settings.offline_only {
            return Err(TranslationError::OfflineModeBlocked);
        }
        let req = TranslationRequest::new("Hello, Snipark!", settings, ui_locale, false, true);
        let timeout = Duration::from_secs(settings.timeout_secs.clamp(3, 120));
        self.dispatch_provider(req.provider, &req, timeout, None, None)
    }

    fn translate_with_override(
        &self,
        settings: &TranslationSettings,
        req: &TranslationRequest,
        endpoint_override: Option<&str>,
        cancel: Option<&AtomicBool>,
    ) -> Result<TranslationResponse, TranslationError> {
        check_cancelled(cancel)?;
        if settings.offline_only {
            return Err(TranslationError::OfflineModeBlocked);
        }
        if !settings.enabled {
            return Err(TranslationError::Disabled);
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

        let timeout = Duration::from_secs(settings.timeout_secs.clamp(3, 120));
        self.dispatch_provider(req.provider, req, timeout, endpoint_override, cancel)
    }

    fn dispatch_provider(
        &self,
        provider: TranslationProvider,
        req: &TranslationRequest,
        timeout: Duration,
        endpoint_override: Option<&str>,
        cancel: Option<&AtomicBool>,
    ) -> Result<TranslationResponse, TranslationError> {
        check_cancelled(cancel)?;
        let translated = match provider {
            TranslationProvider::Bing => {
                self.translate_bing(req, timeout, endpoint_override, cancel)?
            }
            TranslationProvider::Google => {
                self.translate_google(req, timeout, endpoint_override, cancel)?
            }
            TranslationProvider::MyMemory => self.translate_mymemory(
                req,
                timeout,
                endpoint_override.unwrap_or(MYMEMORY_GET_URL),
                cancel,
            )?,
        };
        check_cancelled(cancel)?;

        Ok(TranslationResponse {
            request_id: req.request_id.clone(),
            provider,
            translated_text: translated,
            target_lang_code: req.target_lang_code.clone(),
        })
    }

    fn translate_bing(
        &self,
        req: &TranslationRequest,
        timeout: Duration,
        origin_override: Option<&str>,
        cancel: Option<&AtomicBool>,
    ) -> Result<String, TranslationError> {
        let target = bing_lang_code(&req.target_lang_code);

        for attempt in 0..2 {
            check_cancelled(cancel)?;
            let token = self.resolve_bing_token(timeout, origin_override, attempt > 0, cancel)?;
            check_cancelled(cancel)?;
            let iid_param = if token.iid.matches('.').count() >= 2 {
                token.iid.clone()
            } else {
                format!("{}.1", token.iid)
            };
            let base = token.origin.trim_end_matches('/');
            let url = format!(
                "{base}/ttranslatev3?isVertical=1&IG={}&IID={iid_param}",
                token.ig
            );
            let form_body = form_urlencoded::Serializer::new(String::new())
                .append_pair("fromLang", "auto-detect")
                .append_pair("text", &req.text)
                .append_pair("to", target)
                .append_pair("token", &token.token)
                .append_pair("key", &token.key)
                .append_pair("tryFetchingGenderDebiasedTranslations", "true")
                .finish();

            let mut req_builder = self
                .agent()
                .post(&url)
                .config()
                .timeout_global(Some(timeout))
                .build()
                .header("Content-Type", "application/x-www-form-urlencoded")
                .header("Origin", base)
                .header("Referer", &format!("{base}/translator"));
            if !token.cookie_header.is_empty() {
                req_builder = req_builder.header("Cookie", &token.cookie_header);
            }
            let mut resp = req_builder.send(form_body).map_err(map_ureq_err)?;
            check_cancelled(cancel)?;

            let status = resp.status().as_u16();
            if (status == 401 || status == 403) && attempt == 0 {
                self.invalidate_bing_token();
                continue;
            }
            check_http_status(&mut resp)?;
            let raw = resp
                .body_mut()
                .read_to_string()
                .map_err(|e| TranslationError::Network(e.to_string()))?;

            if let Some(text) = parse_bing_translation_json(&raw) {
                return Ok(text);
            }
            // Bing returns JSON object `{"statusCode": 205, ...}` when token/key expires.
            if attempt == 0 && raw.contains("statusCode") {
                self.invalidate_bing_token();
                continue;
            }
            let detail: String = raw.chars().take(180).collect();
            return Err(TranslationError::ProviderError { status, detail });
        }

        Err(TranslationError::EmptyResponse)
    }

    fn invalidate_bing_token(&self) {
        if let Ok(mut slot) = self.bing_token.lock() {
            *slot = None;
        }
    }

    fn resolve_bing_token(
        &self,
        timeout: Duration,
        origin_override: Option<&str>,
        force_refresh: bool,
        cancel: Option<&AtomicBool>,
    ) -> Result<BingSessionToken, TranslationError> {
        check_cancelled(cancel)?;
        if !force_refresh
            && let Ok(slot) = self.bing_token.lock()
            && let Some(cached) = slot.as_ref()
            && Instant::now() < cached.expires_at
            && origin_override.is_none_or(|o| o.trim_end_matches('/') == cached.origin)
        {
            return Ok(cached.clone());
        }

        let candidates: Vec<&str> = match origin_override {
            Some(o) => vec![o.trim_end_matches('/')],
            None => vec![BING_PRIMARY_ORIGIN, BING_FALLBACK_ORIGIN],
        };

        let mut last_err = TranslationError::Network("failed to fetch Bing translator page".into());
        for origin in candidates {
            check_cancelled(cancel)?;
            match self.fetch_bing_token_from(origin, timeout) {
                Ok(tok) => {
                    if let Ok(mut slot) = self.bing_token.lock() {
                        *slot = Some(tok.clone());
                    }
                    return Ok(tok);
                }
                Err(err) => {
                    last_err = err;
                }
            }
        }
        Err(last_err)
    }

    fn fetch_bing_token_from(
        &self,
        origin: &str,
        timeout: Duration,
    ) -> Result<BingSessionToken, TranslationError> {
        let page_url = format!("{origin}/translator");
        let mut resp = self
            .agent()
            .get(&page_url)
            .config()
            .timeout_global(Some(timeout))
            .build()
            .header("Accept-Language", "zh-CN,zh;q=0.9,en;q=0.8")
            .call()
            .map_err(map_ureq_err)?;

        check_http_status(&mut resp)?;
        let final_origin = {
            let uri = resp.get_uri();
            match (uri.scheme_str(), uri.authority()) {
                (Some(scheme), Some(auth)) => format!("{scheme}://{auth}"),
                _ => origin.to_string(),
            }
        };
        let cookie_header = collect_cookie_header(&resp);
        let html = resp
            .body_mut()
            .read_to_string()
            .map_err(|e| TranslationError::Network(e.to_string()))?;

        let (ig, iid, key, token, ttl_ms) =
            parse_bing_page_tokens(&html).ok_or_else(|| TranslationError::ProviderError {
                status: 200,
                detail: "failed to parse Bing translator session token".into(),
            })?;
        // Refresh slightly ahead of server expiry (minimum 60s, capped to 25min).
        let safe_ttl_secs = (ttl_ms / 1000).saturating_sub(60).clamp(60, 1500);
        Ok(BingSessionToken {
            origin: final_origin,
            ig,
            iid,
            key,
            token,
            cookie_header,
            expires_at: Instant::now() + Duration::from_secs(safe_ttl_secs),
        })
    }

    fn translate_google(
        &self,
        req: &TranslationRequest,
        timeout: Duration,
        endpoint_override: Option<&str>,
        cancel: Option<&AtomicBool>,
    ) -> Result<String, TranslationError> {
        let tl = google_lang_code(&req.target_lang_code);
        let endpoints: Vec<(String, bool)> = match endpoint_override {
            Some(base_url) => vec![(
                format!("{base_url}?client=gtx&sl=auto&tl={tl}&dt=t&ie=UTF-8&oe=UTF-8"),
                false,
            )],
            None => vec![
                (
                    format!(
                        "{GOOGLE_CLIENTS5_URL}?client=dict-chrome-ex&sl=auto&tl={tl}&ie=UTF-8&oe=UTF-8"
                    ),
                    true,
                ),
                (
                    format!(
                        "{GOOGLE_GTX_URL}?client=dict-chrome-ex&sl=auto&tl={tl}&dt=t&ie=UTF-8&oe=UTF-8"
                    ),
                    false,
                ),
                (
                    format!("{GOOGLE_GTX_URL}?client=gtx&sl=auto&tl={tl}&dt=t&ie=UTF-8&oe=UTF-8"),
                    false,
                ),
            ],
        };
        self.translate_google_endpoints(req, timeout, &endpoints, cancel)
    }

    fn translate_google_endpoints(
        &self,
        req: &TranslationRequest,
        timeout: Duration,
        endpoints: &[(String, bool)],
        cancel: Option<&AtomicBool>,
    ) -> Result<String, TranslationError> {
        let form_body = form_urlencoded::Serializer::new(String::new())
            .append_pair("q", &req.text)
            .finish();
        let deadline = Instant::now() + timeout;
        let mut saw_rate_limit = false;
        let mut last_err = TranslationError::EmptyResponse;

        for (idx, (url, is_clients5)) in endpoints.iter().enumerate() {
            check_cancelled(cancel)?;
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(if saw_rate_limit {
                    TranslationError::RateLimited
                } else {
                    TranslationError::Timeout
                });
            }
            let attempt_timeout = if idx + 1 < endpoints.len() {
                remaining.min(Duration::from_secs(8))
            } else {
                remaining
            };

            let resp_res = self
                .agent()
                .post(url)
                .config()
                .timeout_global(Some(attempt_timeout))
                .build()
                .header("Content-Type", "application/x-www-form-urlencoded")
                .send(form_body.as_str())
                .map_err(map_ureq_err);
            check_cancelled(cancel)?;

            let mut resp = match resp_res {
                Ok(r) => r,
                Err(err) => {
                    last_err = err;
                    continue;
                }
            };

            if let Err(err) = check_http_status(&mut resp) {
                if matches!(err, TranslationError::RateLimited) {
                    saw_rate_limit = true;
                }
                last_err = err;
                continue;
            }
            let raw = match resp.body_mut().read_to_string() {
                Ok(s) => s,
                Err(e) => {
                    last_err = TranslationError::Network(e.to_string());
                    continue;
                }
            };
            let parsed = if *is_clients5 {
                parse_google_clients5_json(&raw).or_else(|| parse_google_gtx_json(&raw))
            } else {
                parse_google_gtx_json(&raw).or_else(|| parse_google_clients5_json(&raw))
            };
            if let Some(text) = parsed {
                return Ok(text);
            }
            last_err = TranslationError::EmptyResponse;
        }

        if saw_rate_limit {
            Err(TranslationError::RateLimited)
        } else {
            Err(last_err)
        }
    }

    fn translate_mymemory(
        &self,
        req: &TranslationRequest,
        timeout: Duration,
        base_url: &str,
        cancel: Option<&AtomicBool>,
    ) -> Result<String, TranslationError> {
        let dst = mymemory_lang_code(&req.target_lang_code);
        let src = detect_source_lang_for_mymemory(&req.text, dst);
        let langpair = format!("{src}|{dst}");

        let chunks = split_mymemory_chunks(&req.text, MYMEMORY_MAX_CHUNK_BYTES);
        let mut out = String::new();
        for (idx, chunk) in chunks.iter().enumerate() {
            check_cancelled(cancel)?;
            let trimmed = chunk.trim();
            if trimmed.is_empty() {
                if idx > 0 {
                    out.push('\n');
                }
                continue;
            }
            let query = form_urlencoded::Serializer::new(String::new())
                .append_pair("q", trimmed)
                .append_pair("langpair", &langpair)
                .finish();
            let url = format!("{base_url}?{query}");

            let mut resp = self
                .agent()
                .get(&url)
                .config()
                .timeout_global(Some(timeout))
                .build()
                .call()
                .map_err(map_ureq_err)?;
            check_cancelled(cancel)?;

            check_http_status(&mut resp)?;
            let parsed: MyMemoryResponse = resp
                .body_mut()
                .read_json()
                .map_err(|e| TranslationError::Network(e.to_string()))?;

            let status_code = match &parsed.response_status {
                Value::Number(n) => n.as_u64().unwrap_or(200) as u16,
                Value::String(s) => s.parse::<u16>().unwrap_or(200),
                _ => 200,
            };
            if status_code == 429 {
                return Err(TranslationError::RateLimited);
            }
            if status_code != 200 {
                return Err(TranslationError::ProviderError {
                    status: status_code,
                    detail: parsed
                        .response_details
                        .unwrap_or_else(|| "MyMemory translation failed".into()),
                });
            }

            let translated_piece = parsed
                .response_data
                .and_then(|d| d.translated_text)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .ok_or(TranslationError::EmptyResponse)?;

            if translated_piece.contains("MYMEMORY WARNING") {
                return Err(TranslationError::RateLimited);
            }
            if idx > 0 && !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&translated_piece);
        }

        let final_text = out.trim().to_string();
        if final_text.is_empty() {
            Err(TranslationError::EmptyResponse)
        } else {
            Ok(final_text)
        }
    }
}

fn map_ureq_err(err: ureq::Error) -> TranslationError {
    match err {
        ureq::Error::Timeout(_) => TranslationError::Timeout,
        other => TranslationError::Network(other.to_string()),
    }
}

fn check_http_status(resp: &mut ureq::http::Response<ureq::Body>) -> Result<(), TranslationError> {
    let status = resp.status().as_u16();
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
    Ok(())
}

fn collect_cookie_header(resp: &ureq::http::Response<ureq::Body>) -> String {
    let mut pairs = Vec::new();
    for val in resp.headers().get_all("set-cookie") {
        if let Ok(raw) = val.to_str()
            && let Some(first_segment) = raw.split(';').next()
        {
            let trimmed = first_segment.trim();
            if trimmed.contains('=') {
                pairs.push(trimmed.to_string());
            }
        }
    }
    pairs.join("; ")
}

fn bing_lang_code(code: &str) -> &str {
    match code {
        "zh-CN" => "zh-Hans",
        "en-US" => "en",
        "ja-JP" => "ja",
        "ko-KR" => "ko",
        other => other,
    }
}

fn google_lang_code(code: &str) -> &str {
    match code {
        "zh-CN" => "zh-CN",
        "en-US" => "en",
        "ja-JP" => "ja",
        "ko-KR" => "ko",
        other => other,
    }
}

fn mymemory_lang_code(code: &str) -> &str {
    match code {
        "zh-CN" => "zh-CN",
        "en-US" => "en",
        "ja-JP" => "ja",
        "ko-KR" => "ko",
        other => other,
    }
}

/// Extracts `(IG, IID, key, token, ttl_ms)` from Bing Translator HTML.
pub fn parse_bing_page_tokens(html: &str) -> Option<(String, String, String, String, u64)> {
    let ig =
        extract_quoted_after(html, "IG:\"").or_else(|| extract_quoted_after(html, "IG: \""))?;
    let iid =
        extract_quoted_after(html, "data-iid=\"").unwrap_or_else(|| "translator.5028".to_string());

    let marker = "params_AbusePreventionHelper";
    let start = html.find(marker)?;
    let rest = &html[start + marker.len()..];
    let bracket_open = rest.find('[')?;
    let bracket_close = rest[bracket_open + 1..].find(']')?;
    let inner = &rest[bracket_open + 1..bracket_open + 1 + bracket_close];
    let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
    if parts.len() < 3 {
        return None;
    }
    let key = parts[0].trim_matches('"').trim_matches('\'').to_string();
    let token = parts[1].trim_matches('"').trim_matches('\'').to_string();
    let ttl_ms = parts[2]
        .trim_matches('"')
        .trim_matches('\'')
        .parse::<u64>()
        .unwrap_or(1_800_000);
    if ig.is_empty() || key.is_empty() || token.is_empty() {
        return None;
    }
    Some((ig, iid, key, token, ttl_ms))
}

fn extract_quoted_after(haystack: &str, prefix: &str) -> Option<String> {
    let pos = haystack.find(prefix)?;
    let rest = &haystack[pos + prefix.len()..];
    let end = rest.find('"')?;
    let val = &rest[..end];
    if val.is_empty() {
        None
    } else {
        Some(val.to_string())
    }
}

/// Parses Bing `/ttranslatev3` JSON (`[{"translations":[{"text":"..."}]}]`).
pub fn parse_bing_translation_json(raw: &str) -> Option<String> {
    let v: Value = serde_json::from_str(raw).ok()?;
    let arr = v.as_array()?;
    let mut out = String::new();
    for item in arr {
        if let Some(translations) = item.get("translations").and_then(Value::as_array) {
            for t in translations {
                if let Some(txt) = t.get("text").and_then(Value::as_str) {
                    out.push_str(txt);
                }
            }
        }
    }
    let trimmed = out.trim().to_string();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

/// Parses Google `translate_a/single?client=gtx&dt=t` nested JSON array (`[[["seg", ...], ...]]`).
pub fn parse_google_gtx_json(raw: &str) -> Option<String> {
    let v: Value = serde_json::from_str(raw).ok()?;
    let outer = v.as_array()?;
    let segments = outer.first()?.as_array()?;
    let mut out = String::new();
    for seg in segments {
        if let Some(piece) = seg
            .as_array()
            .and_then(|s| s.first())
            .and_then(Value::as_str)
        {
            out.push_str(piece);
        }
    }
    let trimmed = out.trim().to_string();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

/// Parses Google `clients5.google.com/translate_a/t?client=dict-chrome-ex` JSON responses:
/// - `sl=auto`: `[["translated", "src"], ...]`
/// - explicit `sl`: `["translated", ...]`
/// - object fallback: `{"sentences": [{"trans": "..."}]}`
pub fn parse_google_clients5_json(raw: &str) -> Option<String> {
    let v: Value = serde_json::from_str(raw).ok()?;
    let mut out = String::new();
    match &v {
        Value::Array(arr) => {
            for item in arr {
                match item {
                    Value::String(s) => out.push_str(s),
                    Value::Array(inner) => {
                        if let Some(s) = inner.first().and_then(Value::as_str) {
                            out.push_str(s);
                        } else {
                            for nested in inner {
                                if let Some(s) = nested
                                    .as_array()
                                    .and_then(|pair| pair.first())
                                    .and_then(Value::as_str)
                                {
                                    out.push_str(s);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        Value::Object(obj) => {
            if let Some(sentences) = obj.get("sentences").and_then(Value::as_array) {
                for sentence in sentences {
                    if let Some(trans) = sentence.get("trans").and_then(Value::as_str) {
                        out.push_str(trans);
                    }
                }
            }
        }
        _ => return None,
    }
    let trimmed = out.trim().to_string();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

/// Lightweight script-based source language detector for MyMemory (which rejects `auto|...`).
pub fn detect_source_lang_for_mymemory(text: &str, target_code: &str) -> &'static str {
    let mut kana = 0usize;
    let mut hangul = 0usize;
    let mut han = 0usize;
    let mut cyrillic = 0usize;
    let mut arabic = 0usize;
    let mut latin = 0usize;

    for ch in text.chars() {
        match ch {
            '\u{3040}'..='\u{30FF}' | '\u{31F0}'..='\u{31FF}' => kana += 1,
            '\u{AC00}'..='\u{D7AF}' | '\u{1100}'..='\u{11FF}' => hangul += 1,
            '\u{4E00}'..='\u{9FFF}' | '\u{3400}'..='\u{4DBF}' => han += 1,
            '\u{0400}'..='\u{04FF}' => cyrillic += 1,
            '\u{0600}'..='\u{06FF}' => arabic += 1,
            'a'..='z' | 'A'..='Z' => latin += 1,
            _ => {}
        }
    }

    let guessed = if kana > 0 && (kana * 2 >= han || kana >= 2) {
        "ja"
    } else if hangul > 0 && hangul >= han {
        "ko"
    } else if han > 0 && han * 2 >= latin {
        "zh-CN"
    } else if cyrillic > latin {
        "ru"
    } else if arabic > latin {
        "ar"
    } else {
        "en"
    };

    if guessed.eq_ignore_ascii_case(target_code) {
        if target_code.eq_ignore_ascii_case("en") {
            "zh-CN"
        } else {
            "en"
        }
    } else {
        guessed
    }
}

/// Splits text into UTF-8 chunks bounded by `max_bytes`, preferring line and whitespace boundaries.
pub fn split_mymemory_chunks(text: &str, max_bytes: usize) -> Vec<String> {
    let limit = max_bytes.max(32);
    if text.len() <= limit {
        return vec![text.to_string()];
    }

    let mut chunks = Vec::new();
    let mut current = String::new();
    for line in text.lines() {
        if current.len() + line.len() + usize::from(!current.is_empty()) <= limit {
            if !current.is_empty() {
                current.push('\n');
            }
            current.push_str(line);
            continue;
        }
        if !current.is_empty() {
            chunks.push(std::mem::take(&mut current));
        }
        if line.len() <= limit {
            current.push_str(line);
            continue;
        }
        let mut rest = line;
        while !rest.is_empty() {
            if rest.len() <= limit {
                chunks.push(rest.to_string());
                break;
            }
            let mut split_at = limit;
            while split_at > 0 && !rest.is_char_boundary(split_at) {
                split_at -= 1;
            }
            // Prefer splitting on whitespace or CJK punctuation inside the back half.
            let candidate = &rest[..split_at];
            let nice_break = candidate
                .rfind(|c: char| {
                    c.is_whitespace() || matches!(c, '。' | '！' | '？' | '.' | ',' | ';')
                })
                .filter(|&pos| pos >= split_at / 3)
                .map(|pos| pos + candidate[pos..].chars().next().map_or(1, char::len_utf8));
            let idx = nice_break.unwrap_or(split_at).max(1);
            chunks.push(rest[..idx].to_string());
            rest = &rest[idx..];
        }
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{Shutdown, SocketAddr, TcpListener};
    use std::thread::{self, JoinHandle};

    use super::*;

    fn spawn_mock_http_sequence(
        responses: Vec<(&'static str, &'static str, &'static str, &'static str)>,
    ) -> (SocketAddr, JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let mut seen_requests = Vec::new();
            for (status_line, content_type, extra_headers, body) in responses {
                let (mut sock, _) = listener.accept().unwrap();
                let mut req_buf = Vec::with_capacity(2048);
                let mut chunk = [0u8; 1024];
                let mut header_end: Option<usize> = None;
                let mut content_length: usize = 0;
                loop {
                    let n = match sock.read(&mut chunk) {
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
                seen_requests.push(String::from_utf8_lossy(&req_buf).to_string());

                let resp = format!(
                    "HTTP/1.1 {status_line}\r\nContent-Type: {content_type}\r\n{extra_headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes());
                let _ = sock.flush();
                let _ = sock.shutdown(Shutdown::Both);
            }
            seen_requests
        });
        (addr, server)
    }

    #[test]
    fn enforces_offline_disabled_consent_and_sensitive_gates() {
        let translator = FreeMachineTranslator::new();
        let mut settings = TranslationSettings {
            enabled: true,
            offline_only: true,
            consent_accepted: true,
            ..Default::default()
        };

        let req = TranslationRequest::new("hello", &settings, ResolvedLocale::ZhCn, false, false);
        assert_eq!(
            translator.translate(&settings, &req),
            Err(TranslationError::OfflineModeBlocked)
        );

        settings.offline_only = false;
        settings.enabled = false;
        assert_eq!(
            translator.translate(&settings, &req),
            Err(TranslationError::Disabled)
        );

        settings.enabled = true;
        settings.consent_accepted = false;
        assert_eq!(
            translator.translate(&settings, &req),
            Err(TranslationError::ConsentRequired)
        );

        settings.consent_accepted = true;
        let sensitive_req =
            TranslationRequest::new("secret-pass", &settings, ResolvedLocale::ZhCn, true, false);
        assert_eq!(
            translator.translate(&settings, &sensitive_req),
            Err(TranslationError::SensitiveConfirmationRequired)
        );
    }

    #[test]
    fn parses_all_three_free_keyless_providers_via_local_mock() {
        // 1. Bing Web (fetches IG/IID/params_AbusePreventionHelper + Set-Cookie then posts ttranslatev3)
        {
            let bing_html = r#"<html><script>IG:"ABCDEF1234",var params_AbusePreventionHelper = [1700000000,"tok-xyz-99",3600000];</script><div data-iid="translator.5028"></div></html>"#;
            let bing_json = r#"[{"translations":[{"text":"世界你好","to":"zh-Hans"}]}]"#;
            let (addr, srv) = spawn_mock_http_sequence(vec![
                (
                    "200 OK",
                    "text/html",
                    "Set-Cookie: MUID=abc123; Path=/; Secure\r\n",
                    bing_html,
                ),
                ("200 OK", "application/json", "", bing_json),
            ]);
            let tr = FreeMachineTranslator::new();
            let settings = TranslationSettings {
                enabled: true,
                provider: TranslationProvider::Bing,
                consent_accepted: true,
                ..Default::default()
            };
            let req = TranslationRequest::new(
                "Hello world",
                &settings,
                ResolvedLocale::ZhCn,
                false,
                false,
            );
            let origin = format!("http://{addr}");
            let res = tr
                .translate_with_override(&settings, &req, Some(&origin), None)
                .unwrap();
            assert_eq!(res.provider, TranslationProvider::Bing);
            assert_eq!(res.translated_text, "世界你好");
            let seen = srv.join().unwrap();
            assert_eq!(seen.len(), 2);
            assert!(
                seen[1].contains("/ttranslatev3?isVertical=1&IG=ABCDEF1234&IID=translator.5028.1")
            );
            assert!(seen[1].contains("token=tok-xyz-99"));
            assert!(seen[1].to_ascii_lowercase().contains("cookie: muid=abc123"));
            assert!(seen[1].to_ascii_lowercase().contains("origin: http://"));
        }

        // 2. Google gtx (multi-segment array concatenation)
        {
            let google_json = r#"[[["第一句。","First sentence.",null,null,10],["第二句。","Second sentence.",null,null,10]],null,"en"]"#;
            let (addr, srv) =
                spawn_mock_http_sequence(vec![("200 OK", "application/json", "", google_json)]);
            let tr = FreeMachineTranslator::new();
            let settings = TranslationSettings {
                enabled: true,
                provider: TranslationProvider::Google,
                consent_accepted: true,
                ..Default::default()
            };
            let req = TranslationRequest::new(
                "First sentence. Second sentence.",
                &settings,
                ResolvedLocale::ZhCn,
                false,
                false,
            );
            let url = format!("http://{addr}/translate_a/single");
            let res = tr
                .translate_with_override(&settings, &req, Some(&url), None)
                .unwrap();
            assert_eq!(res.provider, TranslationProvider::Google);
            assert_eq!(res.translated_text, "第一句。第二句。");
            let _ = srv.join().unwrap();
        }

        // 3. MyMemory (auto-detected langpair + JSON parsing)
        {
            let mm_json = r#"{"responseStatus":200,"responseData":{"translatedText":"你好世界"}}"#;
            let (addr, srv) =
                spawn_mock_http_sequence(vec![("200 OK", "application/json", "", mm_json)]);
            let tr = FreeMachineTranslator::new();
            let settings = TranslationSettings {
                enabled: true,
                provider: TranslationProvider::MyMemory,
                consent_accepted: true,
                ..Default::default()
            };
            let req = TranslationRequest::new(
                "Hello world",
                &settings,
                ResolvedLocale::ZhCn,
                false,
                false,
            );
            let url = format!("http://{addr}/get");
            let res = tr
                .translate_with_override(&settings, &req, Some(&url), None)
                .unwrap();
            assert_eq!(res.provider, TranslationProvider::MyMemory);
            assert_eq!(res.translated_text, "你好世界");
            let seen = srv.join().unwrap();
            assert!(seen[0].contains("langpair=en%7Czh-CN"));
        }
    }

    #[test]
    fn maps_rate_limit_and_provider_errors_and_chunks_mymemory() {
        let (addr, srv) = spawn_mock_http_sequence(vec![(
            "429 Too Many Requests",
            "text/plain",
            "",
            "slow down",
        )]);
        let tr = FreeMachineTranslator::new();
        let settings = TranslationSettings {
            enabled: true,
            provider: TranslationProvider::Google,
            consent_accepted: true,
            ..Default::default()
        };
        let req = TranslationRequest::new("hello", &settings, ResolvedLocale::EnUs, false, false);
        let url = format!("http://{addr}/translate_a/single");
        assert_eq!(
            tr.translate_with_override(&settings, &req, Some(&url), None),
            Err(TranslationError::RateLimited)
        );
        let _ = srv.join().unwrap();

        assert_eq!(detect_source_lang_for_mymemory("你好世界", "en"), "zh-CN");
        assert_eq!(detect_source_lang_for_mymemory("こんにちは", "zh-CN"), "ja");
        assert_eq!(detect_source_lang_for_mymemory("안녕하세요", "en"), "ko");
        assert_eq!(detect_source_lang_for_mymemory("Hello", "zh-CN"), "en");
        // Never returns identical src|dst
        assert_eq!(detect_source_lang_for_mymemory("Hello", "en"), "zh-CN");

        let long_text = "word ".repeat(140);
        let chunks = split_mymemory_chunks(&long_text, 450);
        assert!(chunks.len() >= 2);
        assert!(chunks.iter().all(|c| c.len() <= 450));
    }

    #[test]
    fn cancelled_flag_aborts_translation_immediately() {
        let tr = FreeMachineTranslator::new();
        let settings = TranslationSettings {
            enabled: true,
            provider: TranslationProvider::Bing,
            consent_accepted: true,
            ..Default::default()
        };
        let req = TranslationRequest::new("hello", &settings, ResolvedLocale::ZhCn, false, false);
        let cancel = AtomicBool::new(true);
        assert_eq!(
            tr.translate_cancellable(&settings, &req, &cancel),
            Err(TranslationError::Cancelled)
        );
    }

    #[test]
    fn google_multi_endpoint_fallback_recovers_from_429_and_parses_clients5() {
        assert_eq!(
            parse_google_clients5_json(r#"[["你好，世界","en"]]"#).as_deref(),
            Some("你好，世界")
        );
        assert_eq!(
            parse_google_clients5_json(r#"["第一句。","第二句。"]"#).as_deref(),
            Some("第一句。第二句。")
        );
        assert_eq!(
            parse_google_clients5_json(r#"{"sentences":[{"trans":"你好"}]}"#).as_deref(),
            Some("你好")
        );

        let (addr, srv) = spawn_mock_http_sequence(vec![
            ("429 Too Many Requests", "text/plain", "", "rate limited"),
            (
                "200 OK",
                "application/json",
                "",
                r#"[["备用通道成功","en"]]"#,
            ),
        ]);
        let tr = FreeMachineTranslator::new();
        let settings = TranslationSettings {
            enabled: true,
            provider: TranslationProvider::Google,
            consent_accepted: true,
            ..Default::default()
        };
        let req = TranslationRequest::new(
            "Fallback works",
            &settings,
            ResolvedLocale::ZhCn,
            false,
            false,
        );
        let endpoints = vec![
            (
                format!("http://{addr}/translate_a/t?client=dict-chrome-ex"),
                true,
            ),
            (
                format!("http://{addr}/translate_a/single?client=dict-chrome-ex"),
                false,
            ),
        ];
        let translated = tr
            .translate_google_endpoints(&req, Duration::from_secs(5), &endpoints, None)
            .unwrap();
        assert_eq!(translated, "备用通道成功");
        let seen = srv.join().unwrap();
        assert_eq!(seen.len(), 2);
        assert!(seen[0].contains("/translate_a/t"));
        assert!(seen[1].contains("/translate_a/single"));
    }
}
