use std::convert::Infallible;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::sync::broadcast;
use uuid::Uuid;

const MAX_BATCH_BYTES: usize = 8 * 1024 * 1024;
const MAX_ATTACHMENT_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone)]
struct AppState {
    conn: Arc<Mutex<Connection>>,
    attachments_dir: PathBuf,
    bootstrap_token_hash: [u8; 32],
    notify_tx: broadcast::Sender<u64>,
    max_attachment_bytes: usize,
}

#[derive(Debug, Serialize, Deserialize)]
struct RegisterDeviceRequest {
    bootstrap_token: String,
    device_id: String,
    display_name: String,
    signing_pubkey_hex: String,
    dh_pubkey_hex: String,
    fingerprint: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct RegisterDeviceResponse {
    device_id: String,
    device_token: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct RemoteDeviceInfo {
    device_id: String,
    display_name: String,
    fingerprint: String,
    revoked: bool,
    last_seen_at: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct ServerBatchRecord {
    seq: u64,
    batch: serde_json::Value,
}

#[derive(Debug, Serialize, Deserialize)]
struct PullBatchesResponse {
    batches: Vec<ServerBatchRecord>,
    next_cursor: u64,
}

#[derive(Debug, Deserialize)]
struct PullQuery {
    #[serde(default)]
    since: u64,
    #[serde(default = "default_pull_limit")]
    limit: usize,
}

fn default_pull_limit() -> usize {
    50
}

fn sha256_bytes(input: &[u8]) -> [u8; 32] {
    Sha256::digest(input).into()
}

fn sha256_hex(input: &[u8]) -> String {
    hex::encode(sha256_bytes(input))
}

fn ct_hash_eq(a: &[u8; 32], b: &[u8; 32]) -> bool {
    bool::from(a.ct_eq(b))
}

fn extract_bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn init_db(data_dir: &Path) -> Result<Connection, String> {
    fs::create_dir_all(data_dir).map_err(|e| e.to_string())?;
    let conn = Connection::open(data_dir.join("snipark-server.db")).map_err(|e| e.to_string())?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA foreign_keys = ON;
         PRAGMA synchronous = NORMAL;

         CREATE TABLE IF NOT EXISTS devices (
             device_id TEXT PRIMARY KEY,
             display_name TEXT NOT NULL,
             signing_pubkey_hex TEXT NOT NULL,
             dh_pubkey_hex TEXT NOT NULL,
             fingerprint TEXT NOT NULL,
             token_sha256 TEXT NOT NULL,
             revoked INTEGER NOT NULL DEFAULT 0,
             created_at TEXT NOT NULL,
             last_seen_at TEXT NOT NULL
         );

         CREATE TABLE IF NOT EXISTS batches (
             seq INTEGER PRIMARY KEY AUTOINCREMENT,
             batch_id TEXT NOT NULL UNIQUE,
             device_id TEXT NOT NULL REFERENCES devices(device_id),
             sha256 TEXT NOT NULL,
             payload_json TEXT NOT NULL,
             created_at TEXT NOT NULL
         );

         CREATE TABLE IF NOT EXISTS attachments (
             sha256 TEXT PRIMARY KEY,
             byte_size INTEGER NOT NULL,
             uploader_device_id TEXT NOT NULL,
             created_at TEXT NOT NULL
         );",
    )
    .map_err(|e| e.to_string())?;
    Ok(conn)
}

fn authorize_device(state: &AppState, headers: &HeaderMap) -> Result<String, Response> {
    let Some(token) = extract_bearer(headers) else {
        return Err((StatusCode::UNAUTHORIZED, "missing bearer token").into_response());
    };
    let token_hash = sha256_hex(token.as_bytes());
    let conn = state
        .conn
        .lock()
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "db lock poisoned").into_response())?;
    let row: Option<(String, String, i32)> = conn
        .query_row(
            "SELECT device_id, token_sha256, revoked FROM devices WHERE token_sha256 = ?1",
            params![token_hash],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response())?;
    let Some((device_id, stored_hash, revoked)) = row else {
        return Err((StatusCode::UNAUTHORIZED, "invalid device token").into_response());
    };
    if revoked != 0 {
        return Err((StatusCode::FORBIDDEN, "device has been revoked").into_response());
    }
    let a = sha256_bytes(stored_hash.as_bytes());
    let b = sha256_bytes(token_hash.as_bytes());
    if !ct_hash_eq(&a, &b) {
        return Err((StatusCode::UNAUTHORIZED, "invalid device token").into_response());
    }
    let now = Utc::now().to_rfc3339();
    let _ = conn.execute(
        "UPDATE devices SET last_seen_at = ?1 WHERE device_id = ?2",
        params![now, device_id],
    );
    Ok(device_id)
}

fn validate_sha256_hex(raw: &str) -> bool {
    raw.len() == 64 && raw.bytes().all(|b| b.is_ascii_hexdigit())
}

async fn health() -> impl IntoResponse {
    (
        StatusCode::OK,
        Json(serde_json::json!({ "status": "ok", "protocol": 1 })),
    )
}

async fn register_device(
    State(state): State<AppState>,
    Json(req): Json<RegisterDeviceRequest>,
) -> Response {
    let submitted_hash = sha256_bytes(req.bootstrap_token.as_bytes());
    if !ct_hash_eq(&submitted_hash, &state.bootstrap_token_hash) {
        return (StatusCode::UNAUTHORIZED, "invalid bootstrap token").into_response();
    }
    if req.device_id.trim().is_empty() || req.device_id.len() > 128 {
        return (StatusCode::BAD_REQUEST, "invalid device_id").into_response();
    }
    let mut token_bytes = [0u8; 32];
    if getrandom::fill(&mut token_bytes).is_err() {
        return (StatusCode::INTERNAL_SERVER_ERROR, "rng failure").into_response();
    }
    let device_token = hex::encode(token_bytes);
    let token_sha = sha256_hex(device_token.as_bytes());
    let now = Utc::now().to_rfc3339();

    let res = {
        let Ok(conn) = state.conn.lock() else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "db lock poisoned").into_response();
        };
        conn.execute(
            "INSERT INTO devices (
                device_id, display_name, signing_pubkey_hex, dh_pubkey_hex,
                fingerprint, token_sha256, revoked, created_at, last_seen_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7, ?7)
             ON CONFLICT(device_id) DO UPDATE SET
                display_name = excluded.display_name,
                signing_pubkey_hex = excluded.signing_pubkey_hex,
                dh_pubkey_hex = excluded.dh_pubkey_hex,
                fingerprint = excluded.fingerprint,
                token_sha256 = excluded.token_sha256,
                revoked = 0,
                last_seen_at = excluded.last_seen_at",
            params![
                req.device_id,
                req.display_name,
                req.signing_pubkey_hex,
                req.dh_pubkey_hex,
                req.fingerprint,
                token_sha,
                now
            ],
        )
    };
    if let Err(err) = res {
        return (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response();
    }
    (
        StatusCode::CREATED,
        Json(RegisterDeviceResponse {
            device_id: req.device_id,
            device_token,
        }),
    )
        .into_response()
}

async fn list_devices(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(resp) = authorize_device(&state, &headers) {
        return resp;
    }
    let Ok(conn) = state.conn.lock() else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "db lock poisoned").into_response();
    };
    let mut stmt = match conn.prepare(
        "SELECT device_id, display_name, fingerprint, revoked, last_seen_at
         FROM devices ORDER BY created_at ASC",
    ) {
        Ok(s) => s,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    let rows = match stmt.query_map([], |r| {
        Ok(RemoteDeviceInfo {
            device_id: r.get(0)?,
            display_name: r.get(1)?,
            fingerprint: r.get(2)?,
            revoked: r.get::<_, i32>(3)? != 0,
            last_seen_at: r.get(4)?,
        })
    }) {
        Ok(it) => it,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    let mut out = Vec::new();
    for item in rows {
        match item {
            Ok(d) => out.push(d),
            Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
        }
    }
    (StatusCode::OK, Json(out)).into_response()
}

async fn revoke_device(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(target_id): AxumPath<String>,
) -> Response {
    if let Err(resp) = authorize_device(&state, &headers) {
        return resp;
    }
    let Ok(conn) = state.conn.lock() else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "db lock poisoned").into_response();
    };
    match conn.execute(
        "UPDATE devices SET revoked = 1 WHERE device_id = ?1",
        params![target_id],
    ) {
        Ok(0) => (StatusCode::NOT_FOUND, "device not found").into_response(),
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

async fn push_batch(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(batch): Json<serde_json::Value>,
) -> Response {
    let device_id = match authorize_device(&state, &headers) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    let proto = batch
        .get("protocol_version")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    if proto != 1 {
        return (StatusCode::BAD_REQUEST, "unsupported protocol_version").into_response();
    }
    let batch_id = batch
        .get("batch_id")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| Uuid::now_v7().to_string());
    let sha = batch
        .get("sha256")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let payload_json = match serde_json::to_string(&batch) {
        Ok(s) => s,
        Err(e) => return (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    };
    if payload_json.len() > MAX_BATCH_BYTES {
        return (StatusCode::PAYLOAD_TOO_LARGE, "batch exceeds limit").into_response();
    }
    let now = Utc::now().to_rfc3339();
    let seq = {
        let Ok(conn) = state.conn.lock() else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "db lock poisoned").into_response();
        };
        if let Ok(Some(existing)) = conn
            .query_row(
                "SELECT seq FROM batches WHERE batch_id = ?1",
                params![batch_id],
                |r| r.get::<_, i64>(0),
            )
            .optional()
        {
            return (
                StatusCode::OK,
                Json(serde_json::json!({ "seq": existing.max(0) as u64 })),
            )
                .into_response();
        }
        if let Err(e) = conn.execute(
            "INSERT INTO batches (batch_id, device_id, sha256, payload_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![batch_id, device_id, sha, payload_json, now],
        ) {
            return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response();
        }
        conn.last_insert_rowid().max(0) as u64
    };
    let _ = state.notify_tx.send(seq);
    (StatusCode::CREATED, Json(serde_json::json!({ "seq": seq }))).into_response()
}

async fn pull_batches(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<PullQuery>,
) -> Response {
    if let Err(resp) = authorize_device(&state, &headers) {
        return resp;
    }
    let limit = q.limit.clamp(1, 200) as i64;
    let Ok(conn) = state.conn.lock() else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "db lock poisoned").into_response();
    };
    let mut stmt = match conn
        .prepare("SELECT seq, payload_json FROM batches WHERE seq > ?1 ORDER BY seq ASC LIMIT ?2")
    {
        Ok(s) => s,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    let rows = match stmt.query_map(params![q.since as i64, limit], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
    }) {
        Ok(it) => it,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    let mut batches = Vec::new();
    let mut next_cursor = q.since;
    for item in rows {
        let Ok((seq, payload_json)) = item else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "row decode failed").into_response();
        };
        let Ok(batch) = serde_json::from_str::<serde_json::Value>(&payload_json) else {
            continue;
        };
        let seq_u = seq.max(0) as u64;
        next_cursor = next_cursor.max(seq_u);
        batches.push(ServerBatchRecord { seq: seq_u, batch });
    }
    (
        StatusCode::OK,
        Json(PullBatchesResponse {
            batches,
            next_cursor,
        }),
    )
        .into_response()
}

async fn put_attachment(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(sha256): AxumPath<String>,
    body: Bytes,
) -> Response {
    let device_id = match authorize_device(&state, &headers) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    let sha_lower = sha256.to_ascii_lowercase();
    if !validate_sha256_hex(&sha_lower) {
        return (StatusCode::BAD_REQUEST, "invalid sha256").into_response();
    }
    if body.len() > state.max_attachment_bytes {
        return (StatusCode::PAYLOAD_TOO_LARGE, "attachment exceeds limit").into_response();
    }
    let dir = state.attachments_dir.join(&sha_lower[..2]);
    if let Err(e) = fs::create_dir_all(&dir) {
        return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response();
    }
    let dest = dir.join(format!("{sha_lower}.enc"));
    let tmp = dir.join(format!(".{sha_lower}.{}.part", Uuid::now_v7().simple()));
    if let Err(e) = fs::write(&tmp, &body) {
        let _ = fs::remove_file(&tmp);
        return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response();
    }
    if let Err(e) = fs::rename(&tmp, &dest) {
        let _ = fs::remove_file(&tmp);
        return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response();
    }
    let now = Utc::now().to_rfc3339();
    if let Ok(conn) = state.conn.lock() {
        let _ = conn.execute(
            "INSERT OR IGNORE INTO attachments (sha256, byte_size, uploader_device_id, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![sha_lower, body.len() as i64, device_id, now],
        );
    }
    StatusCode::CREATED.into_response()
}

async fn get_attachment(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(sha256): AxumPath<String>,
) -> Response {
    if let Err(resp) = authorize_device(&state, &headers) {
        return resp;
    }
    let sha_lower = sha256.to_ascii_lowercase();
    if !validate_sha256_hex(&sha_lower) {
        return (StatusCode::BAD_REQUEST, "invalid sha256").into_response();
    }
    let path = state
        .attachments_dir
        .join(&sha_lower[..2])
        .join(format!("{sha_lower}.enc"));
    match fs::read(&path) {
        Ok(bytes) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/octet-stream")],
            bytes,
        )
            .into_response(),
        Err(_) => (StatusCode::NOT_FOUND, "attachment not found").into_response(),
    }
}

async fn sse_events(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(resp) = authorize_device(&state, &headers) {
        return resp;
    }
    let rx = state.notify_tx.subscribe();
    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        loop {
            match rx.recv().await {
                Ok(seq) => {
                    let event = Event::default().data(seq.to_string());
                    return Some((Ok::<Event, Infallible>(event), rx));
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
            }
        }
    });
    Sse::new(stream)
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(20))
                .text("ping"),
        )
        .into_response()
}

fn build_router(state: AppState) -> Router {
    let max_att = state.max_attachment_bytes;
    Router::new()
        .route("/v1/health", get(health))
        .route("/v1/devices/register", post(register_device))
        .route("/v1/devices", get(list_devices))
        .route("/v1/devices/{id}", delete(revoke_device))
        .route("/v1/batches", post(push_batch).get(pull_batches))
        .route(
            "/v1/attachments/{sha256}",
            put(put_attachment)
                .get(get_attachment)
                .layer(DefaultBodyLimit::max(max_att)),
        )
        .route("/v1/events", get(sse_events))
        .layer(DefaultBodyLimit::max(MAX_BATCH_BYTES))
        .with_state(state)
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let bind_raw = std::env::var("SNIPARK_BIND").unwrap_or_else(|_| "0.0.0.0:8787".to_string());
    let data_dir =
        PathBuf::from(std::env::var("SNIPARK_DATA_DIR").unwrap_or_else(|_| "/data".to_string()));
    let Ok(bootstrap_token) = std::env::var("SNIPARK_BOOTSTRAP_TOKEN") else {
        eprintln!("SNIPARK_BOOTSTRAP_TOKEN env var is required");
        std::process::exit(2);
    };
    if bootstrap_token.trim().len() < 16 {
        eprintln!("SNIPARK_BOOTSTRAP_TOKEN must be at least 16 characters");
        std::process::exit(2);
    }
    let max_attachment_bytes = std::env::var("SNIPARK_MAX_ATTACHMENT_MB")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .map(|mb| mb.clamp(1, 512) * 1024 * 1024)
        .unwrap_or(MAX_ATTACHMENT_BYTES);

    let conn = match init_db(&data_dir) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("failed to initialize database: {e}");
            std::process::exit(1);
        }
    };
    let attachments_dir = data_dir.join("attachments");
    let _ = fs::create_dir_all(&attachments_dir);
    let (notify_tx, _) = broadcast::channel::<u64>(256);

    let state = AppState {
        conn: Arc::new(Mutex::new(conn)),
        attachments_dir,
        bootstrap_token_hash: sha256_bytes(bootstrap_token.trim().as_bytes()),
        notify_tx,
        max_attachment_bytes,
    };

    let addr: SocketAddr = match bind_raw.parse() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("invalid SNIPARK_BIND {bind_raw:?}: {e}");
            std::process::exit(2);
        }
    };

    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("failed to bind {addr}: {e}");
            std::process::exit(1);
        }
    };
    tracing::info!("snipark-server listening on {addr} (zero-knowledge ciphertext relay)");

    let app = build_router(state);
    if let Err(e) = axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
    {
        eprintln!("server exited with error: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn register_push_pull_attachment_revoke_and_no_plaintext() {
        let dir = tempfile::tempdir().unwrap();
        let conn = init_db(dir.path()).unwrap();
        let att_dir = dir.path().join("attachments");
        fs::create_dir_all(&att_dir).unwrap();
        let (notify_tx, _) = broadcast::channel::<u64>(32);
        let bootstrap = "super-secret-bootstrap-token-1234";
        let state = AppState {
            conn: Arc::new(Mutex::new(conn)),
            attachments_dir: att_dir,
            bootstrap_token_hash: sha256_bytes(bootstrap.as_bytes()),
            notify_tx,
            max_attachment_bytes: 1024 * 1024,
        };
        let app = build_router(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let base = format!("http://{addr}");
        let result = tokio::task::spawn_blocking(move || {
            let agent = ureq::Agent::config_builder()
                .http_status_as_error(false)
                .build()
                .new_agent();

            // Health
            let r = agent.get(&format!("{base}/v1/health")).call().unwrap();
            assert_eq!(r.status().as_u16(), 200);

            // Wrong bootstrap token rejected
            let bad_reg = serde_json::json!({
                "bootstrap_token": "wrong-token-12345678",
                "device_id": "dev-1",
                "display_name": "Dev 1",
                "signing_pubkey_hex": "aa",
                "dh_pubkey_hex": "bb",
                "fingerprint": "1111-2222-3333-4444"
            });
            let r = agent
                .post(&format!("{base}/v1/devices/register"))
                .send_json(&bad_reg)
                .unwrap();
            assert_eq!(r.status().as_u16(), 401);

            // Valid register returns unique token
            let good_reg = serde_json::json!({
                "bootstrap_token": bootstrap,
                "device_id": "dev-1",
                "display_name": "Dev 1",
                "signing_pubkey_hex": "aa",
                "dh_pubkey_hex": "bb",
                "fingerprint": "1111-2222-3333-4444"
            });
            let mut r = agent
                .post(&format!("{base}/v1/devices/register"))
                .send_json(&good_reg)
                .unwrap();
            assert_eq!(r.status().as_u16(), 201);
            let reg: RegisterDeviceResponse = r.body_mut().read_json().unwrap();
            let auth = format!("Bearer {}", reg.device_token);

            // Push ciphertext batch & pull via cursor
            let batch = serde_json::json!({
                "protocol_version": 1,
                "batch_id": "batch-001",
                "device_id": "dev-1",
                "sha256": "deadbeef",
                "envelopes": [{"ciphertext_b64": "ZW5jcnlwdGVk"}]
            });
            let mut r = agent
                .post(&format!("{base}/v1/batches"))
                .header("Authorization", &auth)
                .send_json(&batch)
                .unwrap();
            assert_eq!(r.status().as_u16(), 201);
            let p1: serde_json::Value = r.body_mut().read_json().unwrap();
            let seq = p1["seq"].as_u64().unwrap();

            // Duplicate push is idempotent
            let mut r_dup = agent
                .post(&format!("{base}/v1/batches"))
                .header("Authorization", &auth)
                .send_json(&batch)
                .unwrap();
            let p2: serde_json::Value = r_dup.body_mut().read_json().unwrap();
            assert_eq!(p2["seq"].as_u64().unwrap(), seq);

            let mut pull = agent
                .get(&format!("{base}/v1/batches?since=0&limit=10"))
                .header("Authorization", &auth)
                .call()
                .unwrap();
            let pulled: PullBatchesResponse = pull.body_mut().read_json().unwrap();
            assert_eq!(pulled.batches.len(), 1);
            assert_eq!(pulled.next_cursor, seq);

            // Encrypted attachment PUT/GET & invalid SHA-256 rejected
            let sha = "a".repeat(64);
            let r_bad_sha = agent
                .put(&format!("{base}/v1/attachments/not-a-sha"))
                .header("Authorization", &auth)
                .send(&b"abc"[..])
                .unwrap();
            assert_eq!(r_bad_sha.status().as_u16(), 400);

            let r_put = agent
                .put(&format!("{base}/v1/attachments/{sha}"))
                .header("Authorization", &auth)
                .send(&b"encrypted-blob"[..])
                .unwrap();
            assert_eq!(r_put.status().as_u16(), 201);

            let mut r_get = agent
                .get(&format!("{base}/v1/attachments/{sha}"))
                .header("Authorization", &auth)
                .call()
                .unwrap();
            assert_eq!(r_get.body_mut().read_to_vec().unwrap(), b"encrypted-blob");

            // Revoke device -> subsequent pull fails 403
            let r_rev = agent
                .delete(&format!("{base}/v1/devices/dev-1"))
                .header("Authorization", &auth)
                .call()
                .unwrap();
            assert_eq!(r_rev.status().as_u16(), 204);

            let r_after = agent
                .get(&format!("{base}/v1/batches?since=0"))
                .header("Authorization", &auth)
                .call()
                .unwrap();
            assert_eq!(r_after.status().as_u16(), 403);
            reg.device_token
        })
        .await
        .unwrap();

        // Confirm raw token is NEVER persisted plaintext in SQLite DB.
        let raw_db = fs::read(dir.path().join("snipark-server.db")).unwrap();
        assert!(!raw_db.windows(result.len()).any(|w| w == result.as_bytes()));
        srv.abort();
    }
}
