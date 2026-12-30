use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::crypto::{constant_time_eq, fill_random};
use crate::error::SyncError;

pub const PAIRING_CODE_TTL: Duration = Duration::from_secs(120);
pub const PAIRING_MAX_ATTEMPTS: u32 = 5;

/// Single-use, short-lived, attempt-limited pairing session (`doc/11-sync.md` S02).
#[derive(Debug, Clone)]
pub struct PairingSession {
    code: String,
    expires_at: Instant,
    attempts: u32,
    consumed: bool,
}

impl PairingSession {
    pub fn generate() -> Result<Self, SyncError> {
        let mut buf = [0u8; 4];
        fill_random(&mut buf)?;
        let num = u32::from_le_bytes(buf) % 1_000_000;
        Ok(Self {
            code: format!("{num:06}"),
            expires_at: Instant::now() + PAIRING_CODE_TTL,
            attempts: 0,
            consumed: false,
        })
    }

    pub fn code(&self) -> &str {
        &self.code
    }

    pub fn remaining_secs(&self) -> u64 {
        self.expires_at
            .saturating_duration_since(Instant::now())
            .as_secs()
    }

    pub fn attempts_used(&self) -> u32 {
        self.attempts
    }

    pub fn is_active(&self) -> bool {
        !self.consumed && self.attempts < PAIRING_MAX_ATTEMPTS && Instant::now() < self.expires_at
    }

    pub fn verify_and_consume(&mut self, submitted: &str) -> Result<(), SyncError> {
        if self.consumed {
            return Err(SyncError::Pairing("pairing code already used".into()));
        }
        if Instant::now() >= self.expires_at {
            return Err(SyncError::Pairing("pairing code expired".into()));
        }
        if self.attempts >= PAIRING_MAX_ATTEMPTS {
            return Err(SyncError::Pairing(
                "too many failed pairing attempts".into(),
            ));
        }
        let normalized: String = submitted.chars().filter(|c| c.is_ascii_digit()).collect();
        let expected_hash = Sha256::digest(self.code.as_bytes());
        let actual_hash = Sha256::digest(normalized.as_bytes());
        if constant_time_eq(&expected_hash, &actual_hash) {
            self.consumed = true;
            Ok(())
        } else {
            self.attempts += 1;
            let remaining = PAIRING_MAX_ATTEMPTS.saturating_sub(self.attempts);
            Err(SyncError::Pairing(format!(
                "invalid pairing code ({remaining} attempts remaining)"
            )))
        }
    }
}

pub fn format_pair_uri(addr: &str, device_id: &str, fingerprint: &str, code: &str) -> String {
    let mut url = match url::Url::parse("snipark-pair://v1") {
        Ok(u) => u,
        Err(_) => {
            return format!(
                "snipark-pair://v1?addr={addr}&id={device_id}&fp={fingerprint}&code={code}"
            );
        }
    };
    url.query_pairs_mut()
        .append_pair("addr", addr)
        .append_pair("id", device_id)
        .append_pair("fp", fingerprint)
        .append_pair("code", code);
    url.to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedPairUri {
    pub addr: String,
    pub device_id: Option<String>,
    pub fingerprint: Option<String>,
    pub code: String,
}

pub fn parse_pair_uri(raw: &str) -> Result<ParsedPairUri, SyncError> {
    let url = url::Url::parse(raw.trim())
        .map_err(|e| SyncError::Pairing(format!("invalid pairing URI: {e}")))?;
    if url.scheme() != "snipark-pair" {
        return Err(SyncError::Pairing("unsupported pairing URI scheme".into()));
    }
    let mut addr = None;
    let mut device_id = None;
    let mut fingerprint = None;
    let mut code = None;
    for (k, v) in url.query_pairs() {
        match k.as_ref() {
            "addr" => addr = Some(v.into_owned()),
            "id" => device_id = Some(v.into_owned()),
            "fp" => fingerprint = Some(v.into_owned()),
            "code" => code = Some(v.into_owned()),
            _ => {}
        }
    }
    let Some(addr) = addr.filter(|s| !s.trim().is_empty()) else {
        return Err(SyncError::Pairing("pairing URI missing addr".into()));
    };
    let Some(code) = code.filter(|s| s.len() == 6 && s.chars().all(|c| c.is_ascii_digit())) else {
        return Err(SyncError::Pairing(
            "pairing URI missing valid 6-digit code".into(),
        ));
    };
    Ok(ParsedPairUri {
        addr,
        device_id,
        fingerprint,
        code,
    })
}
