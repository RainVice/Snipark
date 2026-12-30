use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::db::Storage;
use crate::error::StorageError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeerStatus {
    Active,
    Paused,
    Revoked,
}

impl PeerStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
            Self::Revoked => "revoked",
        }
    }

    pub fn parse_str(s: &str) -> Result<Self, StorageError> {
        match s {
            "active" => Ok(Self::Active),
            "paused" => Ok(Self::Paused),
            "revoked" => Ok(Self::Revoked),
            other => Err(StorageError::CorruptDatabase(format!(
                "invalid sync_peers.status: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredPeer {
    pub device_id: String,
    pub display_name: String,
    pub signing_pubkey_hex: String,
    pub dh_pubkey_hex: String,
    pub fingerprint: String,
    pub status: PeerStatus,
    pub real_time_paste: bool,
    pub paired_at: DateTime<Utc>,
    pub last_seen_at: Option<DateTime<Utc>>,
    pub last_addr: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncOutboxRecord {
    pub event_id: String,
    pub origin_device_id: String,
    pub entity_id: String,
    pub op_kind: String,
    pub hlc_ts_ms: i64,
    pub hlc_counter: u32,
    pub protocol_version: u32,
    pub key_epoch: u64,
    pub envelope_json: String,
    pub status: String,
    pub retry_count: u32,
    pub next_retry_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct LogicalClockStamp {
    pub ts_ms: i64,
    pub counter: u32,
    pub device_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingAttachmentRecord {
    pub attachment_id: String,
    pub sha256: String,
    pub byte_size: u64,
    pub width: u32,
    pub height: u32,
    pub mime: String,
    pub thumbnail_png_b64: Option<String>,
    pub source_channel: String,
    pub state: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileTransferRecord {
    pub transfer_id: String,
    pub direction: String,
    pub peer_device_id: String,
    pub file_name: String,
    pub byte_size: u64,
    pub sha256: String,
    pub local_path: Option<String>,
    pub status: String,
    pub error_msg: Option<String>,
    pub created_at: DateTime<Utc>,
}

pub fn ensure_sync_tables(conn: &Connection) -> Result<(), StorageError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS occurrence_origins (
            occurrence_id TEXT PRIMARY KEY REFERENCES occurrences(id) ON DELETE CASCADE,
            device_id TEXT NOT NULL,
            device_name TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_occ_origins_device ON occurrence_origins(device_id);

        CREATE TABLE IF NOT EXISTS sync_state (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS sync_peers (
            device_id TEXT PRIMARY KEY,
            display_name TEXT NOT NULL,
            signing_pubkey_hex TEXT NOT NULL,
            dh_pubkey_hex TEXT NOT NULL,
            fingerprint TEXT NOT NULL,
            status TEXT NOT NULL,
            real_time_paste INTEGER NOT NULL DEFAULT 0,
            paired_at TEXT NOT NULL,
            last_seen_at TEXT,
            last_addr TEXT
        );

        CREATE TABLE IF NOT EXISTS sync_outbox (
            event_id TEXT PRIMARY KEY,
            origin_device_id TEXT NOT NULL,
            entity_id TEXT NOT NULL,
            op_kind TEXT NOT NULL,
            hlc_ts_ms INTEGER NOT NULL,
            hlc_counter INTEGER NOT NULL,
            protocol_version INTEGER NOT NULL,
            key_epoch INTEGER NOT NULL,
            envelope_json TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'pending',
            retry_count INTEGER NOT NULL DEFAULT 0,
            next_retry_at TEXT,
            created_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_sync_outbox_pending ON sync_outbox(status, hlc_ts_ms, hlc_counter);

        CREATE TABLE IF NOT EXISTS sync_outbox_acks (
            event_id TEXT NOT NULL REFERENCES sync_outbox(event_id) ON DELETE CASCADE,
            target TEXT NOT NULL,
            acked_at TEXT NOT NULL,
            PRIMARY KEY (event_id, target)
        );

        CREATE TABLE IF NOT EXISTS sync_applied_events (
            event_id TEXT PRIMARY KEY,
            origin_device_id TEXT NOT NULL,
            entity_id TEXT NOT NULL,
            applied_at TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS sync_tombstones (
            entity_id TEXT NOT NULL,
            entity_kind TEXT NOT NULL,
            deleted_hlc_ts_ms INTEGER NOT NULL,
            deleted_hlc_counter INTEGER NOT NULL,
            deleted_by_device_id TEXT NOT NULL,
            deleted_at TEXT NOT NULL,
            PRIMARY KEY (entity_id, entity_kind)
        );

        CREATE TABLE IF NOT EXISTS sync_field_clocks (
            entity_id TEXT NOT NULL,
            field_name TEXT NOT NULL,
            hlc_ts_ms INTEGER NOT NULL,
            hlc_counter INTEGER NOT NULL,
            device_id TEXT NOT NULL,
            PRIMARY KEY (entity_id, field_name)
        );

        CREATE TABLE IF NOT EXISTS sync_pending_attachments (
            attachment_id TEXT PRIMARY KEY,
            sha256 TEXT NOT NULL,
            byte_size INTEGER NOT NULL,
            width INTEGER NOT NULL,
            height INTEGER NOT NULL,
            mime TEXT NOT NULL,
            thumbnail_png_b64 TEXT,
            source_channel TEXT NOT NULL,
            state TEXT NOT NULL DEFAULT 'metadata_only',
            created_at TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS sync_remote_batches (
            channel TEXT NOT NULL,
            batch_id TEXT NOT NULL,
            device_id TEXT NOT NULL,
            sha256 TEXT NOT NULL,
            applied_at TEXT NOT NULL,
            PRIMARY KEY (channel, batch_id)
        );

        CREATE TABLE IF NOT EXISTS sync_file_transfers (
            transfer_id TEXT PRIMARY KEY,
            direction TEXT NOT NULL,
            peer_device_id TEXT NOT NULL,
            file_name TEXT NOT NULL,
            byte_size INTEGER NOT NULL,
            sha256 TEXT NOT NULL,
            local_path TEXT,
            status TEXT NOT NULL,
            error_msg TEXT,
            created_at TEXT NOT NULL
        );",
    )?;
    Ok(())
}

fn parse_ts(raw: &str, col: &str) -> Result<DateTime<Utc>, StorageError> {
    DateTime::parse_from_rfc3339(raw)
        .map(|d| d.with_timezone(&Utc))
        .map_err(|e| StorageError::CorruptDatabase(format!("invalid {col} timestamp {raw:?}: {e}")))
}

impl Storage {
    pub fn get_sync_state(&self, key: &str) -> Result<Option<String>, StorageError> {
        let val = self
            .conn_ref()
            .query_row(
                "SELECT value FROM sync_state WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()?;
        Ok(val)
    }

    pub fn set_sync_state(&mut self, key: &str, value: &str) -> Result<(), StorageError> {
        self.conn_ref().execute(
            "INSERT INTO sync_state (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn next_logical_clock(
        &mut self,
        device_id: &str,
        now_ms: i64,
    ) -> Result<LogicalClockStamp, StorageError> {
        let tx = self.conn_mut().transaction()?;
        let prev_ts: i64 = tx
            .query_row(
                "SELECT value FROM sync_state WHERE key = 'hlc_ts_ms'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let prev_counter: u32 = tx
            .query_row(
                "SELECT value FROM sync_state WHERE key = 'hlc_counter'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);

        let (ts_ms, counter) = if now_ms > prev_ts {
            (now_ms, 0)
        } else {
            (prev_ts, prev_counter.saturating_add(1))
        };

        tx.execute(
            "INSERT INTO sync_state (key, value) VALUES ('hlc_ts_ms', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![ts_ms.to_string()],
        )?;
        tx.execute(
            "INSERT INTO sync_state (key, value) VALUES ('hlc_counter', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![counter.to_string()],
        )?;
        tx.commit()?;
        Ok(LogicalClockStamp {
            ts_ms,
            counter,
            device_id: device_id.to_string(),
        })
    }

    pub fn observe_remote_clock(
        &mut self,
        remote_ts_ms: i64,
        remote_counter: u32,
        now_ms: i64,
    ) -> Result<(), StorageError> {
        let tx = self.conn_mut().transaction()?;
        let prev_ts: i64 = tx
            .query_row(
                "SELECT value FROM sync_state WHERE key = 'hlc_ts_ms'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let prev_counter: u32 = tx
            .query_row(
                "SELECT value FROM sync_state WHERE key = 'hlc_counter'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);

        let next_ts = prev_ts.max(remote_ts_ms).max(now_ms);
        let next_counter = if next_ts == prev_ts && next_ts == remote_ts_ms {
            prev_counter.max(remote_counter).saturating_add(1)
        } else if next_ts == prev_ts {
            prev_counter.saturating_add(1)
        } else if next_ts == remote_ts_ms {
            remote_counter.saturating_add(1)
        } else {
            0
        };

        tx.execute(
            "INSERT INTO sync_state (key, value) VALUES ('hlc_ts_ms', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![next_ts.to_string()],
        )?;
        tx.execute(
            "INSERT INTO sync_state (key, value) VALUES ('hlc_counter', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![next_counter.to_string()],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn active_key_epoch(&self) -> Result<u64, StorageError> {
        Ok(self
            .get_sync_state("active_key_epoch")?
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(1))
    }

    pub fn set_active_key_epoch(&mut self, epoch: u64) -> Result<(), StorageError> {
        self.set_sync_state("active_key_epoch", &epoch.to_string())
    }

    pub fn record_occurrence_origin(
        &mut self,
        occurrence_id: &str,
        device_id: &str,
        device_name: &str,
    ) -> Result<(), StorageError> {
        self.conn_ref().execute(
            "INSERT INTO occurrence_origins (occurrence_id, device_id, device_name)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(occurrence_id) DO UPDATE SET
               device_id = excluded.device_id,
               device_name = excluded.device_name",
            params![occurrence_id, device_id, device_name],
        )?;
        Ok(())
    }

    pub fn list_known_devices(&self) -> Result<Vec<(String, String)>, StorageError> {
        let mut stmt = self.conn_ref().prepare(
            "SELECT device_id, MAX(device_name) FROM occurrence_origins
             GROUP BY device_id ORDER BY device_id ASC",
        )?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    // ---- Peers ----

    pub fn upsert_sync_peer(&mut self, peer: &StoredPeer) -> Result<(), StorageError> {
        self.conn_ref().execute(
            "INSERT INTO sync_peers (
                device_id, display_name, signing_pubkey_hex, dh_pubkey_hex,
                fingerprint, status, real_time_paste, paired_at, last_seen_at, last_addr
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(device_id) DO UPDATE SET
                display_name = excluded.display_name,
                signing_pubkey_hex = excluded.signing_pubkey_hex,
                dh_pubkey_hex = excluded.dh_pubkey_hex,
                fingerprint = excluded.fingerprint,
                status = excluded.status,
                real_time_paste = excluded.real_time_paste,
                last_seen_at = COALESCE(excluded.last_seen_at, sync_peers.last_seen_at),
                last_addr = COALESCE(excluded.last_addr, sync_peers.last_addr)",
            params![
                peer.device_id,
                peer.display_name,
                peer.signing_pubkey_hex,
                peer.dh_pubkey_hex,
                peer.fingerprint,
                peer.status.as_str(),
                i32::from(peer.real_time_paste),
                peer.paired_at.to_rfc3339(),
                peer.last_seen_at.map(|t| t.to_rfc3339()),
                peer.last_addr,
            ],
        )?;
        Ok(())
    }

    pub fn list_sync_peers(&self) -> Result<Vec<StoredPeer>, StorageError> {
        let mut stmt = self.conn_ref().prepare(
            "SELECT device_id, display_name, signing_pubkey_hex, dh_pubkey_hex,
                    fingerprint, status, real_time_paste, paired_at, last_seen_at, last_addr
             FROM sync_peers ORDER BY paired_at ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, i32>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, Option<String>>(8)?,
                row.get::<_, Option<String>>(9)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (
                device_id,
                display_name,
                signing_pubkey_hex,
                dh_pubkey_hex,
                fingerprint,
                status_s,
                rtp,
                paired_s,
                seen_s,
                last_addr,
            ) = r?;
            out.push(StoredPeer {
                device_id,
                display_name,
                signing_pubkey_hex,
                dh_pubkey_hex,
                fingerprint,
                status: PeerStatus::parse_str(&status_s)?,
                real_time_paste: rtp != 0,
                paired_at: parse_ts(&paired_s, "sync_peers.paired_at")?,
                last_seen_at: seen_s
                    .as_deref()
                    .map(|s| parse_ts(s, "sync_peers.last_seen_at"))
                    .transpose()?,
                last_addr,
            });
        }
        Ok(out)
    }

    pub fn get_sync_peer(&self, device_id: &str) -> Result<Option<StoredPeer>, StorageError> {
        let mut peers = self.list_sync_peers()?;
        Ok(peers.drain(..).find(|p| p.device_id == device_id))
    }

    pub fn set_peer_status(
        &mut self,
        device_id: &str,
        status: PeerStatus,
    ) -> Result<(), StorageError> {
        self.conn_ref().execute(
            "UPDATE sync_peers SET status = ?1 WHERE device_id = ?2",
            params![status.as_str(), device_id],
        )?;
        Ok(())
    }

    pub fn rename_sync_peer(
        &mut self,
        device_id: &str,
        display_name: &str,
    ) -> Result<(), StorageError> {
        let trimmed = display_name.trim();
        if trimmed.is_empty() {
            return Err(StorageError::CorruptDatabase(
                "peer display name cannot be empty".into(),
            ));
        }
        self.conn_ref().execute(
            "UPDATE sync_peers SET display_name = ?1 WHERE device_id = ?2",
            params![trimmed, device_id],
        )?;
        Ok(())
    }

    pub fn set_peer_real_time_paste(
        &mut self,
        device_id: &str,
        allowed: bool,
    ) -> Result<(), StorageError> {
        self.conn_ref().execute(
            "UPDATE sync_peers SET real_time_paste = ?1 WHERE device_id = ?2",
            params![i32::from(allowed), device_id],
        )?;
        Ok(())
    }

    // ---- Outbox & Acks ----

    pub fn enqueue_outbox(&mut self, rec: &SyncOutboxRecord) -> Result<(), StorageError> {
        self.conn_ref().execute(
            "INSERT OR IGNORE INTO sync_outbox (
                event_id, origin_device_id, entity_id, op_kind,
                hlc_ts_ms, hlc_counter, protocol_version, key_epoch,
                envelope_json, status, retry_count, next_retry_at, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                rec.event_id,
                rec.origin_device_id,
                rec.entity_id,
                rec.op_kind,
                rec.hlc_ts_ms,
                rec.hlc_counter as i64,
                rec.protocol_version as i64,
                rec.key_epoch as i64,
                rec.envelope_json,
                rec.status,
                rec.retry_count as i64,
                rec.next_retry_at.map(|t| t.to_rfc3339()),
                rec.created_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn list_unacked_outbox_for_target(
        &self,
        target: &str,
        limit: usize,
    ) -> Result<Vec<SyncOutboxRecord>, StorageError> {
        let mut stmt = self.conn_ref().prepare(
            "SELECT o.event_id, o.origin_device_id, o.entity_id, o.op_kind,
                    o.hlc_ts_ms, o.hlc_counter, o.protocol_version, o.key_epoch,
                    o.envelope_json, o.status, o.retry_count, o.next_retry_at, o.created_at
             FROM sync_outbox o
             WHERE o.status = 'pending'
               AND NOT EXISTS (
                 SELECT 1 FROM sync_outbox_acks a WHERE a.event_id = o.event_id AND a.target = ?1
               )
             ORDER BY o.hlc_ts_ms ASC, o.hlc_counter ASC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![target, limit.max(1) as i64], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, i64>(6)?,
                row.get::<_, i64>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, String>(9)?,
                row.get::<_, i64>(10)?,
                row.get::<_, Option<String>>(11)?,
                row.get::<_, String>(12)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (
                event_id,
                origin_device_id,
                entity_id,
                op_kind,
                hlc_ts_ms,
                hlc_counter,
                protocol_version,
                key_epoch,
                envelope_json,
                status,
                retry_count,
                next_retry_s,
                created_s,
            ) = r?;
            out.push(SyncOutboxRecord {
                event_id,
                origin_device_id,
                entity_id,
                op_kind,
                hlc_ts_ms,
                hlc_counter: hlc_counter.max(0) as u32,
                protocol_version: protocol_version.max(0) as u32,
                key_epoch: key_epoch.max(0) as u64,
                envelope_json,
                status,
                retry_count: retry_count.max(0) as u32,
                next_retry_at: next_retry_s
                    .as_deref()
                    .map(|s| parse_ts(s, "sync_outbox.next_retry_at"))
                    .transpose()?,
                created_at: parse_ts(&created_s, "sync_outbox.created_at")?,
            });
        }
        Ok(out)
    }

    pub fn ack_outbox_for_target(
        &mut self,
        event_ids: &[String],
        target: &str,
        now: DateTime<Utc>,
    ) -> Result<(), StorageError> {
        let tx = self.conn_mut().transaction()?;
        let now_s = now.to_rfc3339();
        for id in event_ids {
            tx.execute(
                "INSERT OR IGNORE INTO sync_outbox_acks (event_id, target, acked_at)
                 VALUES (?1, ?2, ?3)",
                params![id, target, now_s],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn count_pending_outbox(&self) -> Result<u64, StorageError> {
        let count: i64 = self.conn_ref().query_row(
            "SELECT COUNT(*) FROM sync_outbox WHERE status = 'pending'",
            [],
            |row| row.get(0),
        )?;
        Ok(count.max(0) as u64)
    }

    pub fn count_unacked_outbox_for_target(&self, target: &str) -> Result<u64, StorageError> {
        let count: i64 = self.conn_ref().query_row(
            "SELECT COUNT(*) FROM sync_outbox o
             WHERE o.status = 'pending'
               AND NOT EXISTS (
                 SELECT 1 FROM sync_outbox_acks a WHERE a.event_id = o.event_id AND a.target = ?1
               )",
            params![target],
            |row| row.get(0),
        )?;
        Ok(count.max(0) as u64)
    }

    // ---- Idempotency, Tombstones, Field LWW ----

    pub fn is_event_applied(&self, event_id: &str) -> Result<bool, StorageError> {
        let exists: bool = self.conn_ref().query_row(
            "SELECT COUNT(*) > 0 FROM sync_applied_events WHERE event_id = ?1",
            params![event_id],
            |row| row.get(0),
        )?;
        Ok(exists)
    }

    pub fn mark_event_applied(
        &mut self,
        event_id: &str,
        origin_device_id: &str,
        entity_id: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, StorageError> {
        let changed = self.conn_ref().execute(
            "INSERT OR IGNORE INTO sync_applied_events (event_id, origin_device_id, entity_id, applied_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![event_id, origin_device_id, entity_id, now.to_rfc3339()],
        )?;
        Ok(changed > 0)
    }

    pub fn has_tombstone(&self, entity_id: &str, entity_kind: &str) -> Result<bool, StorageError> {
        let exists: bool = self.conn_ref().query_row(
            "SELECT COUNT(*) > 0 FROM sync_tombstones WHERE entity_id = ?1 AND entity_kind = ?2",
            params![entity_id, entity_kind],
            |row| row.get(0),
        )?;
        Ok(exists)
    }

    pub fn record_tombstone(
        &mut self,
        entity_id: &str,
        entity_kind: &str,
        clock: &LogicalClockStamp,
        now: DateTime<Utc>,
    ) -> Result<(), StorageError> {
        self.conn_ref().execute(
            "INSERT INTO sync_tombstones (
                entity_id, entity_kind, deleted_hlc_ts_ms, deleted_hlc_counter, deleted_by_device_id, deleted_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(entity_id, entity_kind) DO UPDATE SET
                deleted_hlc_ts_ms = MAX(sync_tombstones.deleted_hlc_ts_ms, excluded.deleted_hlc_ts_ms),
                deleted_hlc_counter = CASE
                    WHEN excluded.deleted_hlc_ts_ms > sync_tombstones.deleted_hlc_ts_ms THEN excluded.deleted_hlc_counter
                    WHEN excluded.deleted_hlc_ts_ms = sync_tombstones.deleted_hlc_ts_ms THEN MAX(sync_tombstones.deleted_hlc_counter, excluded.deleted_hlc_counter)
                    ELSE sync_tombstones.deleted_hlc_counter
                END,
                deleted_by_device_id = excluded.deleted_by_device_id",
            params![
                entity_id,
                entity_kind,
                clock.ts_ms,
                clock.counter as i64,
                clock.device_id,
                now.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    /// Compares incoming LWW clock against the stored field clock. Returns `true` and updates
    /// the stored clock iff the incoming event wins `(ts_ms, counter, device_id)`.
    pub fn try_advance_field_clock(
        &mut self,
        entity_id: &str,
        field_name: &str,
        incoming: &LogicalClockStamp,
    ) -> Result<bool, StorageError> {
        let current: Option<(i64, i64, String)> = self
            .conn_ref()
            .query_row(
                "SELECT hlc_ts_ms, hlc_counter, device_id FROM sync_field_clocks
                 WHERE entity_id = ?1 AND field_name = ?2",
                params![entity_id, field_name],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        if let Some((ts_ms, counter, dev)) = current {
            let cur = LogicalClockStamp {
                ts_ms,
                counter: counter.max(0) as u32,
                device_id: dev,
            };
            if incoming <= &cur {
                return Ok(false);
            }
        }
        self.conn_ref().execute(
            "INSERT INTO sync_field_clocks (entity_id, field_name, hlc_ts_ms, hlc_counter, device_id)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(entity_id, field_name) DO UPDATE SET
               hlc_ts_ms = excluded.hlc_ts_ms,
               hlc_counter = excluded.hlc_counter,
               device_id = excluded.device_id",
            params![
                entity_id,
                field_name,
                incoming.ts_ms,
                incoming.counter as i64,
                incoming.device_id,
            ],
        )?;
        Ok(true)
    }

    // ---- Remote Batches ----

    pub fn is_remote_batch_applied(
        &self,
        channel: &str,
        batch_id: &str,
    ) -> Result<bool, StorageError> {
        let exists: bool = self.conn_ref().query_row(
            "SELECT COUNT(*) > 0 FROM sync_remote_batches WHERE channel = ?1 AND batch_id = ?2",
            params![channel, batch_id],
            |row| row.get(0),
        )?;
        Ok(exists)
    }

    pub fn mark_remote_batch_applied(
        &mut self,
        channel: &str,
        batch_id: &str,
        device_id: &str,
        sha256: &str,
        now: DateTime<Utc>,
    ) -> Result<(), StorageError> {
        self.conn_ref().execute(
            "INSERT OR IGNORE INTO sync_remote_batches (channel, batch_id, device_id, sha256, applied_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![channel, batch_id, device_id, sha256, now.to_rfc3339()],
        )?;
        Ok(())
    }

    // ---- Pending Attachments (thumbnails first, full image on-demand) ----

    pub fn upsert_pending_attachment(
        &mut self,
        att: &PendingAttachmentRecord,
    ) -> Result<(), StorageError> {
        self.conn_ref().execute(
            "INSERT INTO sync_pending_attachments (
                attachment_id, sha256, byte_size, width, height, mime,
                thumbnail_png_b64, source_channel, state, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(attachment_id) DO UPDATE SET
                thumbnail_png_b64 = COALESCE(excluded.thumbnail_png_b64, sync_pending_attachments.thumbnail_png_b64),
                state = excluded.state",
            params![
                att.attachment_id,
                att.sha256,
                att.byte_size as i64,
                att.width as i64,
                att.height as i64,
                att.mime,
                att.thumbnail_png_b64,
                att.source_channel,
                att.state,
                att.created_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn list_pending_attachments(&self) -> Result<Vec<PendingAttachmentRecord>, StorageError> {
        let mut stmt = self.conn_ref().prepare(
            "SELECT attachment_id, sha256, byte_size, width, height, mime,
                    thumbnail_png_b64, source_channel, state, created_at
             FROM sync_pending_attachments WHERE state != 'downloaded'
             ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, String>(9)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (
                attachment_id,
                sha256,
                byte_size,
                width,
                height,
                mime,
                thumbnail_png_b64,
                source_channel,
                state,
                created_s,
            ) = r?;
            out.push(PendingAttachmentRecord {
                attachment_id,
                sha256,
                byte_size: byte_size.max(0) as u64,
                width: width.max(0) as u32,
                height: height.max(0) as u32,
                mime,
                thumbnail_png_b64,
                source_channel,
                state,
                created_at: parse_ts(&created_s, "sync_pending_attachments.created_at")?,
            });
        }
        Ok(out)
    }

    pub fn set_pending_attachment_state(
        &mut self,
        attachment_id: &str,
        state: &str,
    ) -> Result<(), StorageError> {
        self.conn_ref().execute(
            "UPDATE sync_pending_attachments SET state = ?1 WHERE attachment_id = ?2",
            params![state, attachment_id],
        )?;
        Ok(())
    }

    // ---- File Transfers ----

    pub fn upsert_file_transfer(&mut self, rec: &FileTransferRecord) -> Result<(), StorageError> {
        self.conn_ref().execute(
            "INSERT INTO sync_file_transfers (
                transfer_id, direction, peer_device_id, file_name, byte_size,
                sha256, local_path, status, error_msg, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(transfer_id) DO UPDATE SET
                local_path = COALESCE(excluded.local_path, sync_file_transfers.local_path),
                status = excluded.status,
                error_msg = excluded.error_msg",
            params![
                rec.transfer_id,
                rec.direction,
                rec.peer_device_id,
                rec.file_name,
                rec.byte_size as i64,
                rec.sha256,
                rec.local_path,
                rec.status,
                rec.error_msg,
                rec.created_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn list_file_transfers(&self) -> Result<Vec<FileTransferRecord>, StorageError> {
        let mut stmt = self.conn_ref().prepare(
            "SELECT transfer_id, direction, peer_device_id, file_name, byte_size,
                    sha256, local_path, status, error_msg, created_at
             FROM sync_file_transfers ORDER BY created_at DESC LIMIT 100",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, Option<String>>(8)?,
                row.get::<_, String>(9)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (
                transfer_id,
                direction,
                peer_device_id,
                file_name,
                byte_size,
                sha256,
                local_path,
                status,
                error_msg,
                created_s,
            ) = r?;
            out.push(FileTransferRecord {
                transfer_id,
                direction,
                peer_device_id,
                file_name,
                byte_size: byte_size.max(0) as u64,
                sha256,
                local_path,
                status,
                error_msg,
                created_at: parse_ts(&created_s, "sync_file_transfers.created_at")?,
            });
        }
        Ok(out)
    }

    pub fn get_file_transfer(
        &self,
        transfer_id: &str,
    ) -> Result<Option<FileTransferRecord>, StorageError> {
        let row = self
            .conn_ref()
            .query_row(
                "SELECT transfer_id, direction, peer_device_id, file_name, byte_size,
                        sha256, local_path, status, error_msg, created_at
                 FROM sync_file_transfers WHERE transfer_id = ?1",
                params![transfer_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, i64>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, Option<String>>(6)?,
                        row.get::<_, String>(7)?,
                        row.get::<_, Option<String>>(8)?,
                        row.get::<_, String>(9)?,
                    ))
                },
            )
            .optional()?;
        let Some((
            transfer_id,
            direction,
            peer_device_id,
            file_name,
            byte_size,
            sha256,
            local_path,
            status,
            error_msg,
            created_s,
        )) = row
        else {
            return Ok(None);
        };
        Ok(Some(FileTransferRecord {
            transfer_id,
            direction,
            peer_device_id,
            file_name,
            byte_size: byte_size.max(0) as u64,
            sha256,
            local_path,
            status,
            error_msg,
            created_at: parse_ts(&created_s, "sync_file_transfers.created_at")?,
        }))
    }

    pub fn get_pending_attachment(
        &self,
        attachment_id: &str,
    ) -> Result<Option<PendingAttachmentRecord>, StorageError> {
        let row = self
            .conn_ref()
            .query_row(
                "SELECT attachment_id, sha256, byte_size, width, height, mime,
                        thumbnail_png_b64, source_channel, state, created_at
                 FROM sync_pending_attachments WHERE attachment_id = ?1",
                params![attachment_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, i64>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, Option<String>>(6)?,
                        row.get::<_, String>(7)?,
                        row.get::<_, String>(8)?,
                        row.get::<_, String>(9)?,
                    ))
                },
            )
            .optional()?;
        let Some((
            attachment_id,
            sha256,
            byte_size,
            width,
            height,
            mime,
            thumbnail_png_b64,
            source_channel,
            state,
            created_s,
        )) = row
        else {
            return Ok(None);
        };
        Ok(Some(PendingAttachmentRecord {
            attachment_id,
            sha256,
            byte_size: byte_size.max(0) as u64,
            width: width.max(0) as u32,
            height: height.max(0) as u32,
            mime,
            thumbnail_png_b64,
            source_channel,
            state,
            created_at: parse_ts(&created_s, "sync_pending_attachments.created_at")?,
        }))
    }

    pub fn find_attachment_rel_path_by_sha(
        &self,
        sha256: &str,
    ) -> Result<Option<String>, StorageError> {
        let rel = self
            .conn_ref()
            .query_row(
                "SELECT rel_path FROM attachments WHERE LOWER(sha256) = LOWER(?1) LIMIT 1",
                params![sha256],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        Ok(rel)
    }
}
