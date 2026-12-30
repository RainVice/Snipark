use std::io::{BufRead, BufReader};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::error::SyncError;
use crate::protocol::SyncBatch;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterDeviceRequest {
    pub bootstrap_token: String,
    pub device_id: String,
    pub display_name: String,
    pub signing_pubkey_hex: String,
    pub dh_pubkey_hex: String,
    pub fingerprint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterDeviceResponse {
    pub device_id: String,
    pub device_token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteDeviceInfo {
    pub device_id: String,
    pub display_name: String,
    pub fingerprint: String,
    pub revoked: bool,
    pub last_seen_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerBatchRecord {
    pub seq: u64,
    pub batch: SyncBatch,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PullBatchesResponse {
    pub batches: Vec<ServerBatchRecord>,
    pub next_cursor: u64,
}

/// Client for Snipark's self-hosted zero-knowledge sync server (`snipark-server`).
/// Reuses `ureq 3.6` with native TLS.
#[derive(Clone)]
pub struct SelfHostedClient {
    base_url: String,
    token: Option<String>,
    agent: ureq::Agent,
}

impl SelfHostedClient {
    pub fn new(base_url: String, token: Option<String>) -> Result<Self, SyncError> {
        let base_url = base_url.trim().trim_end_matches('/').to_string();
        if !base_url.starts_with("http://") && !base_url.starts_with("https://") {
            return Err(SyncError::Network(
                "server URL must start with http:// or https://".into(),
            ));
        }
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_recv_response(Some(Duration::from_secs(20)))
            .timeout_per_read(Some(Duration::from_secs(15)))
            .build()
            .new_agent();
        Ok(Self {
            base_url,
            token: token
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            agent,
        })
    }

    fn auth_header(&self) -> Option<String> {
        self.token.as_ref().map(|t| format!("Bearer {t}"))
    }

    pub fn health_check(&self) -> Result<(), SyncError> {
        let url = format!("{}/v1/health", self.base_url);
        let resp = self
            .agent
            .get(&url)
            .call()
            .map_err(|e| SyncError::Network(e.to_string()))?;
        let code = resp.status().as_u16();
        if (200..=299).contains(&code) {
            Ok(())
        } else {
            Err(SyncError::RemoteHttp {
                status: code,
                message: "server health check failed".into(),
            })
        }
    }

    pub fn register_device(
        &self,
        req: &RegisterDeviceRequest,
    ) -> Result<RegisterDeviceResponse, SyncError> {
        let url = format!("{}/v1/devices/register", self.base_url);
        let mut resp = self
            .agent
            .post(&url)
            .send_json(req)
            .map_err(|e| SyncError::Network(e.to_string()))?;
        let code = resp.status().as_u16();
        if code == 401 || code == 403 {
            return Err(SyncError::UnauthorizedRemote {
                status: code,
                message: "invalid bootstrap token".into(),
            });
        }
        if !(200..=299).contains(&code) {
            return Err(SyncError::RemoteHttp {
                status: code,
                message: "device registration failed".into(),
            });
        }
        resp.body_mut()
            .read_json()
            .map_err(|e| SyncError::Network(e.to_string()))
    }

    pub fn list_devices(&self) -> Result<Vec<RemoteDeviceInfo>, SyncError> {
        let url = format!("{}/v1/devices", self.base_url);
        let mut req = self.agent.get(&url);
        if let Some(auth) = self.auth_header() {
            req = req.header("Authorization", &auth);
        }
        let mut resp = req.call().map_err(|e| SyncError::Network(e.to_string()))?;
        let code = resp.status().as_u16();
        if code == 401 || code == 403 {
            return Err(SyncError::UnauthorizedRemote {
                status: code,
                message: "device token unauthorized".into(),
            });
        }
        if !(200..=299).contains(&code) {
            return Err(SyncError::RemoteHttp {
                status: code,
                message: "list devices failed".into(),
            });
        }
        resp.body_mut()
            .read_json()
            .map_err(|e| SyncError::Network(e.to_string()))
    }

    pub fn revoke_device(&self, target_device_id: &str) -> Result<(), SyncError> {
        let url = format!("{}/v1/devices/{target_device_id}", self.base_url);
        let mut req = self.agent.delete(&url);
        if let Some(auth) = self.auth_header() {
            req = req.header("Authorization", &auth);
        }
        let resp = req.call().map_err(|e| SyncError::Network(e.to_string()))?;
        let code = resp.status().as_u16();
        if code == 401 || code == 403 {
            return Err(SyncError::UnauthorizedRemote {
                status: code,
                message: "device revocation unauthorized".into(),
            });
        }
        if !(200..=299).contains(&code) {
            return Err(SyncError::RemoteHttp {
                status: code,
                message: "revoke device failed".into(),
            });
        }
        Ok(())
    }

    pub fn push_batch(&self, batch: &SyncBatch) -> Result<u64, SyncError> {
        #[derive(Deserialize)]
        struct PushResp {
            seq: u64,
        }
        let url = format!("{}/v1/batches", self.base_url);
        let mut req = self.agent.post(&url);
        if let Some(auth) = self.auth_header() {
            req = req.header("Authorization", &auth);
        }
        let mut resp = req
            .send_json(batch)
            .map_err(|e| SyncError::Network(e.to_string()))?;
        let code = resp.status().as_u16();
        if code == 401 || code == 403 {
            return Err(SyncError::UnauthorizedRemote {
                status: code,
                message: "batch push unauthorized".into(),
            });
        }
        if !(200..=299).contains(&code) {
            return Err(SyncError::RemoteHttp {
                status: code,
                message: "batch push failed".into(),
            });
        }
        let body: PushResp = resp
            .body_mut()
            .read_json()
            .map_err(|e| SyncError::Network(e.to_string()))?;
        Ok(body.seq)
    }

    pub fn pull_batches(
        &self,
        since_seq: u64,
        limit: usize,
    ) -> Result<PullBatchesResponse, SyncError> {
        let url = format!(
            "{}/v1/batches?since={since_seq}&limit={}",
            self.base_url,
            limit.clamp(1, 200)
        );
        let mut req = self.agent.get(&url);
        if let Some(auth) = self.auth_header() {
            req = req.header("Authorization", &auth);
        }
        let mut resp = req.call().map_err(|e| SyncError::Network(e.to_string()))?;
        let code = resp.status().as_u16();
        if code == 401 || code == 403 {
            return Err(SyncError::UnauthorizedRemote {
                status: code,
                message: "batch pull unauthorized".into(),
            });
        }
        if !(200..=299).contains(&code) {
            return Err(SyncError::RemoteHttp {
                status: code,
                message: "batch pull failed".into(),
            });
        }
        let parsed: PullBatchesResponse = resp
            .body_mut()
            .read_json()
            .map_err(|e| SyncError::Network(e.to_string()))?;
        for item in &parsed.batches {
            item.batch.verify_integrity()?;
        }
        Ok(parsed)
    }

    pub fn put_attachment(&self, sha256_hex: &str, enc_bytes: &[u8]) -> Result<(), SyncError> {
        let url = format!("{}/v1/attachments/{sha256_hex}", self.base_url);
        let mut req = self
            .agent
            .put(&url)
            .header("Content-Type", "application/octet-stream");
        if let Some(auth) = self.auth_header() {
            req = req.header("Authorization", &auth);
        }
        let resp = req
            .send(enc_bytes)
            .map_err(|e| SyncError::Network(e.to_string()))?;
        let code = resp.status().as_u16();
        if code == 401 || code == 403 {
            return Err(SyncError::UnauthorizedRemote {
                status: code,
                message: "attachment upload unauthorized".into(),
            });
        }
        if !(200..=299).contains(&code) {
            return Err(SyncError::RemoteHttp {
                status: code,
                message: "attachment upload failed".into(),
            });
        }
        Ok(())
    }

    pub fn get_attachment(&self, sha256_hex: &str) -> Result<Vec<u8>, SyncError> {
        let url = format!("{}/v1/attachments/{sha256_hex}", self.base_url);
        let mut req = self.agent.get(&url);
        if let Some(auth) = self.auth_header() {
            req = req.header("Authorization", &auth);
        }
        let mut resp = req.call().map_err(|e| SyncError::Network(e.to_string()))?;
        let code = resp.status().as_u16();
        if code == 401 || code == 403 {
            return Err(SyncError::UnauthorizedRemote {
                status: code,
                message: "attachment download unauthorized".into(),
            });
        }
        if !(200..=299).contains(&code) {
            return Err(SyncError::RemoteHttp {
                status: code,
                message: "attachment download failed".into(),
            });
        }
        resp.body_mut()
            .read_to_vec()
            .map_err(|e| SyncError::Network(e.to_string()))
    }

    /// Listens to SSE change notifications (`GET /v1/events`); notifications only wake a pull
    /// loop — no clipboard data is ever delivered over SSE.
    pub fn listen_sse_notifications<F>(
        &self,
        stop: Arc<AtomicBool>,
        mut on_notify: F,
    ) -> Result<(), SyncError>
    where
        F: FnMut(u64),
    {
        let sse_agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_recv_response(Some(Duration::from_secs(15)))
            .timeout_per_read(Some(Duration::from_secs(45)))
            .build()
            .new_agent();
        let url = format!("{}/v1/events", self.base_url);
        let mut req = sse_agent.get(&url).header("Accept", "text/event-stream");
        if let Some(auth) = self.auth_header() {
            req = req.header("Authorization", &auth);
        }
        let mut resp = req.call().map_err(|e| SyncError::Network(e.to_string()))?;
        let code = resp.status().as_u16();
        if code == 401 || code == 403 {
            return Err(SyncError::UnauthorizedRemote {
                status: code,
                message: "SSE unauthorized".into(),
            });
        }
        if !(200..=299).contains(&code) {
            return Err(SyncError::RemoteHttp {
                status: code,
                message: "SSE connect failed".into(),
            });
        }
        let reader = BufReader::new(resp.body_mut().as_reader());
        for line_res in reader.lines() {
            if stop.load(Ordering::Acquire) {
                break;
            }
            let line = match line_res {
                Ok(l) => l,
                Err(_) => break,
            };
            if let Some(data) = line.strip_prefix("data:")
                && let Ok(seq) = data.trim().parse::<u64>()
            {
                on_notify(seq);
            }
        }
        Ok(())
    }
}
