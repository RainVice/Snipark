use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;

use crate::error::SyncError;
use crate::protocol::SyncBatch;

/// WebDAV immutable-batch client built on existing `ureq 3.6` (native TLS) + `roxmltree`.
/// Zero extra HTTP/TLS stack.
#[derive(Clone)]
pub struct WebDavClient {
    base_url: String,
    folder: String,
    auth_header: Option<String>,
    agent: ureq::Agent,
}

impl WebDavClient {
    pub fn new(
        base_url: String,
        folder: String,
        username: String,
        password: Option<String>,
    ) -> Result<Self, SyncError> {
        let base_url = base_url.trim().trim_end_matches('/').to_string();
        if !base_url.starts_with("http://") && !base_url.starts_with("https://") {
            return Err(SyncError::Network(
                "WebDAV URL must start with http:// or https://".into(),
            ));
        }
        let folder = folder.trim().trim_matches('/').to_string();
        let auth_header = if !username.is_empty() || password.is_some() {
            let token = format!("{}:{}", username, password.unwrap_or_default());
            Some(format!("Basic {}", B64.encode(token.as_bytes())))
        } else {
            None
        };
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .allow_non_standard_methods(true)
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_recv_response(Some(Duration::from_secs(20)))
            .timeout_per_read(Some(Duration::from_secs(15)))
            .build()
            .new_agent();
        Ok(Self {
            base_url,
            folder: if folder.is_empty() {
                "snipark-sync".to_string()
            } else {
                folder
            },
            auth_header,
            agent,
        })
    }

    fn root_url(&self) -> String {
        format!("{}/{}/v1", self.base_url, self.folder)
    }

    fn full_url(&self, rel: &str) -> String {
        format!("{}/{}", self.root_url(), rel.trim_start_matches('/'))
    }

    fn apply_auth(
        &self,
        req: ureq::RequestBuilder<ureq::typestate::WithoutBody>,
    ) -> ureq::RequestBuilder<ureq::typestate::WithoutBody> {
        if let Some(auth) = &self.auth_header {
            req.header("Authorization", auth)
        } else {
            req
        }
    }

    fn apply_auth_body(
        &self,
        req: ureq::RequestBuilder<ureq::typestate::WithBody>,
    ) -> ureq::RequestBuilder<ureq::typestate::WithBody> {
        if let Some(auth) = &self.auth_header {
            req.header("Authorization", auth)
        } else {
            req
        }
    }

    fn mkcol(&self, rel_dir: &str) -> Result<(), SyncError> {
        let url = if rel_dir.is_empty() {
            format!("{}/{}", self.base_url, self.folder)
        } else {
            format!(
                "{}/{}/{}",
                self.base_url,
                self.folder,
                rel_dir.trim_matches('/')
            )
        };
        let mut req_b = ureq::http::Request::builder().method("MKCOL").uri(&url);
        if let Some(auth) = &self.auth_header {
            req_b = req_b.header("Authorization", auth);
        }
        let req = req_b
            .body(())
            .map_err(|e| SyncError::Network(e.to_string()))?;
        let resp = self
            .agent
            .run(req)
            .map_err(|e| SyncError::Network(e.to_string()))?;
        let code = resp.status().as_u16();
        match code {
            200..=299 | 301 | 405 => Ok(()),
            401 | 403 => Err(SyncError::UnauthorizedRemote {
                status: code,
                message: "WebDAV authentication failed".into(),
            }),
            other => Err(SyncError::RemoteHttp {
                status: other,
                message: format!("MKCOL {url} failed"),
            }),
        }
    }

    pub fn ensure_layout(&self, device_id: &str) -> Result<(), SyncError> {
        self.mkcol("")?;
        self.mkcol("v1")?;
        self.mkcol("v1/batches")?;
        self.mkcol(&format!("v1/batches/{device_id}"))?;
        self.mkcol("v1/attachments")?;
        Ok(())
    }

    /// Tests auth, read/write permissions, and temporary probe cleanup (`doc/11-sync.md`).
    pub fn test_connection(&self, device_id: &str) -> Result<(), SyncError> {
        self.ensure_layout(device_id)?;
        let probe_rel = format!("probe-{}.tmp", uuid::Uuid::now_v7().simple());
        let probe_url = self.full_url(&probe_rel);
        let probe_body = b"snipark-webdav-probe-v1";
        let put_resp = self
            .apply_auth_body(self.agent.put(&probe_url))
            .header("Content-Type", "application/octet-stream")
            .send(&probe_body[..])
            .map_err(|e| SyncError::Network(e.to_string()))?;
        let put_code = put_resp.status().as_u16();
        if put_code == 401 || put_code == 403 {
            return Err(SyncError::UnauthorizedRemote {
                status: put_code,
                message: "WebDAV write denied".into(),
            });
        }
        if !(200..=299).contains(&put_code) {
            return Err(SyncError::RemoteHttp {
                status: put_code,
                message: "WebDAV probe PUT failed".into(),
            });
        }
        let mut get_resp = self
            .apply_auth(self.agent.get(&probe_url))
            .call()
            .map_err(|e| SyncError::Network(e.to_string()))?;
        let body = get_resp
            .body_mut()
            .read_to_vec()
            .map_err(|e| SyncError::Network(e.to_string()))?;
        if body != probe_body {
            return Err(SyncError::Network("WebDAV probe readback mismatch".into()));
        }
        let _ = self.apply_auth(self.agent.delete(&probe_url)).call();
        Ok(())
    }

    pub fn push_batch(&self, batch: &SyncBatch) -> Result<(), SyncError> {
        self.ensure_layout(&batch.device_id)?;
        let url = self.full_url(&format!(
            "batches/{}/{}.enc.json",
            batch.device_id, batch.batch_id
        ));
        let json = serde_json::to_vec(batch)?;
        let resp = self
            .apply_auth_body(self.agent.put(&url))
            .header("Content-Type", "application/json")
            .send(&json[..])
            .map_err(|e| SyncError::Network(e.to_string()))?;
        let code = resp.status().as_u16();
        match code {
            200..=299 => Ok(()),
            401 | 403 => Err(SyncError::UnauthorizedRemote {
                status: code,
                message: "WebDAV batch upload unauthorized".into(),
            }),
            other => Err(SyncError::RemoteHttp {
                status: other,
                message: "WebDAV batch upload failed".into(),
            }),
        }
    }

    pub fn list_device_folders(&self) -> Result<Vec<String>, SyncError> {
        self.propfind_names(&self.full_url("batches"), true)
    }

    pub fn list_batches_for_device(&self, device_id: &str) -> Result<Vec<String>, SyncError> {
        let names = self.propfind_names(&self.full_url(&format!("batches/{device_id}")), false)?;
        Ok(names
            .into_iter()
            .filter(|n| n.ends_with(".enc.json"))
            .collect())
    }

    fn propfind_names(&self, url: &str, only_dirs: bool) -> Result<Vec<String>, SyncError> {
        let body = r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/></d:prop></d:propfind>"#;
        let mut req_b = ureq::http::Request::builder()
            .method("PROPFIND")
            .uri(url)
            .header("Depth", "1")
            .header("Content-Type", "application/xml");
        if let Some(auth) = &self.auth_header {
            req_b = req_b.header("Authorization", auth);
        }
        let req = req_b
            .body(body)
            .map_err(|e| SyncError::Network(e.to_string()))?;
        let mut resp = self
            .agent
            .run(req)
            .map_err(|e| SyncError::Network(e.to_string()))?;
        let code = resp.status().as_u16();
        if code == 404 {
            return Ok(Vec::new());
        }
        if code == 401 || code == 403 {
            return Err(SyncError::UnauthorizedRemote {
                status: code,
                message: "WebDAV PROPFIND unauthorized".into(),
            });
        }
        if !(200..=299).contains(&code) {
            return Err(SyncError::RemoteHttp {
                status: code,
                message: format!("WebDAV PROPFIND failed ({code})"),
            });
        }
        let xml = resp
            .body_mut()
            .read_to_string()
            .map_err(|e| SyncError::Network(e.to_string()))?;
        parse_webdav_propfind_names(&xml, only_dirs)
    }

    pub fn fetch_batch(&self, device_id: &str, file_name: &str) -> Result<SyncBatch, SyncError> {
        let url = self.full_url(&format!("batches/{device_id}/{file_name}"));
        let mut resp = self
            .apply_auth(self.agent.get(&url))
            .call()
            .map_err(|e| SyncError::Network(e.to_string()))?;
        let code = resp.status().as_u16();
        if code == 401 || code == 403 {
            return Err(SyncError::UnauthorizedRemote {
                status: code,
                message: "WebDAV batch download unauthorized".into(),
            });
        }
        if !(200..=299).contains(&code) {
            return Err(SyncError::RemoteHttp {
                status: code,
                message: format!("WebDAV GET batch failed ({code})"),
            });
        }
        let bytes = resp
            .body_mut()
            .read_to_vec()
            .map_err(|e| SyncError::Network(e.to_string()))?;
        let batch: SyncBatch = serde_json::from_slice(&bytes)?;
        batch.verify_integrity()?;
        Ok(batch)
    }

    pub fn put_attachment(&self, sha256_hex: &str, enc_bytes: &[u8]) -> Result<(), SyncError> {
        let url = self.full_url(&format!("attachments/{sha256_hex}.enc"));
        let resp = self
            .apply_auth_body(self.agent.put(&url))
            .header("Content-Type", "application/octet-stream")
            .send(enc_bytes)
            .map_err(|e| SyncError::Network(e.to_string()))?;
        let code = resp.status().as_u16();
        match code {
            200..=299 => Ok(()),
            401 | 403 => Err(SyncError::UnauthorizedRemote {
                status: code,
                message: "WebDAV attachment upload unauthorized".into(),
            }),
            other => Err(SyncError::RemoteHttp {
                status: other,
                message: "WebDAV attachment upload failed".into(),
            }),
        }
    }

    pub fn get_attachment(&self, sha256_hex: &str) -> Result<Vec<u8>, SyncError> {
        let url = self.full_url(&format!("attachments/{sha256_hex}.enc"));
        let mut resp = self
            .apply_auth(self.agent.get(&url))
            .call()
            .map_err(|e| SyncError::Network(e.to_string()))?;
        let code = resp.status().as_u16();
        if code == 401 || code == 403 {
            return Err(SyncError::UnauthorizedRemote {
                status: code,
                message: "WebDAV attachment download unauthorized".into(),
            });
        }
        if !(200..=299).contains(&code) {
            return Err(SyncError::RemoteHttp {
                status: code,
                message: format!("WebDAV attachment GET failed ({code})"),
            });
        }
        resp.body_mut()
            .read_to_vec()
            .map_err(|e| SyncError::Network(e.to_string()))
    }
}

pub fn parse_webdav_propfind_names(xml: &str, only_dirs: bool) -> Result<Vec<String>, SyncError> {
    let doc = roxmltree::Document::parse(xml)
        .map_err(|e| SyncError::Network(format!("invalid WebDAV XML: {e}")))?;
    let mut names = Vec::new();
    for node in doc
        .descendants()
        .filter(|n| n.tag_name().name().eq_ignore_ascii_case("response"))
    {
        let href = node
            .descendants()
            .find(|n| n.tag_name().name().eq_ignore_ascii_case("href"))
            .and_then(|n| n.text())
            .unwrap_or("");
        let is_collection = node
            .descendants()
            .any(|n| n.tag_name().name().eq_ignore_ascii_case("collection"));
        if only_dirs && !is_collection {
            continue;
        }
        if !only_dirs && is_collection {
            continue;
        }
        let trimmed = href.trim_end_matches('/');
        if let Some(last) = trimmed.rsplit('/').next()
            && !last.is_empty()
            && last != "batches"
        {
            names.push(last.to_string());
        }
    }
    names.sort();
    names.dedup();
    Ok(names)
}
