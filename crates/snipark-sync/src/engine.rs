use std::collections::BTreeMap;
use std::io::Cursor;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use chrono::Utc;
use image::ImageFormat;
use uuid::Uuid;

use snipark_domain::{Entry, EntryId, ImageAttachment, Representation, RepresentationPayload};
use snipark_storage::{
    LogicalClockStamp, PeerStatus, PendingAttachmentRecord, SYNC_DEVICE_IDENTITY_ACCOUNT,
    SecretStore, Storage, StoredPeer, SyncOutboxRecord, sync_group_key_account,
};

use crate::crypto::{
    DeviceIdentity, GroupKey, decode_hex_32, sha256_hex, unwrap_group_key_from_peer,
    wrap_group_key_for_peer,
};
use crate::error::SyncError;
use crate::protocol::{
    EncryptedEnvelope, EntryFlagField, SYNC_PROTOCOL_VERSION, SyncBatch, SyncOp,
    SyncedEntryPayload, SyncedImageMeta, SyncedRepresentation,
};
use crate::transfer::validate_safe_filename;

pub const MAX_THUMBNAIL_EDGE_PX: u32 = 160;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RealTimePasteCandidate {
    pub entry_id: EntryId,
    pub origin_device_id: String,
    pub origin_device_name: String,
    pub captured_at: chrono::DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyOutcome {
    Applied {
        op_kind: &'static str,
        entity_id: String,
        real_time_candidate: Option<RealTimePasteCandidate>,
    },
    Duplicate,
    IgnoredTombstoned,
    IgnoredStaleClock,
    KeyRotated {
        new_epoch: u64,
    },
}

/// Core shared sync engine reused identically by LAN, WebDAV, and self-hosted backends.
/// Zero UI dependencies, zero plaintext logs.
pub struct SyncEngine {
    identity: DeviceIdentity,
    display_name: String,
    group_keys: BTreeMap<u64, GroupKey>,
    active_epoch: u64,
}

impl SyncEngine {
    pub fn load_or_init(
        storage: &mut Storage,
        secrets: &dyn SecretStore,
        display_name: String,
    ) -> Result<Self, SyncError> {
        let identity = match secrets.get_secret(SYNC_DEVICE_IDENTITY_ACCOUNT)? {
            Some(raw) => DeviceIdentity::from_keyring_json(&raw)?,
            None => {
                let id = DeviceIdentity::generate()?;
                secrets.set_secret(SYNC_DEVICE_IDENTITY_ACCOUNT, &id.to_keyring_json()?)?;
                id
            }
        };
        storage.set_sync_state("device_id", &identity.device_id)?;

        let active_epoch = storage.active_key_epoch()?.max(1);
        let mut group_keys = BTreeMap::new();
        for epoch in 1..=active_epoch {
            if let Some(b64) = secrets.get_secret(&sync_group_key_account(epoch))? {
                group_keys.insert(epoch, GroupKey::from_b64(epoch, &b64)?);
            }
        }
        if let std::collections::btree_map::Entry::Vacant(slot) = group_keys.entry(active_epoch) {
            let key = GroupKey::generate(active_epoch)?;
            secrets.set_secret(&sync_group_key_account(active_epoch), &key.to_b64())?;
            storage.set_active_key_epoch(active_epoch)?;
            slot.insert(key);
        }

        let resolved_name = if display_name.trim().is_empty() {
            format!("Snipark-{}", &identity.fingerprint[..4])
        } else {
            display_name.trim().to_string()
        };

        Ok(Self {
            identity,
            display_name: resolved_name,
            group_keys,
            active_epoch,
        })
    }

    pub fn identity(&self) -> &DeviceIdentity {
        &self.identity
    }

    pub fn display_name(&self) -> &str {
        &self.display_name
    }

    pub fn set_display_name(&mut self, name: String) {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            self.display_name = trimmed.to_string();
        }
    }

    pub fn active_epoch(&self) -> u64 {
        self.active_epoch
    }

    pub fn active_group_key(&self) -> Result<&GroupKey, SyncError> {
        self.group_keys
            .get(&self.active_epoch)
            .ok_or(SyncError::UnknownKeyEpoch(self.active_epoch))
    }

    pub fn group_key_for_epoch(&self, epoch: u64) -> Result<&GroupKey, SyncError> {
        self.group_keys
            .get(&epoch)
            .ok_or(SyncError::UnknownKeyEpoch(epoch))
    }

    pub fn all_group_keys(&self) -> Vec<GroupKey> {
        self.group_keys.values().cloned().collect()
    }

    pub fn install_group_key(
        &mut self,
        storage: &mut Storage,
        secrets: &dyn SecretStore,
        key: GroupKey,
        make_active: bool,
    ) -> Result<(), SyncError> {
        secrets.set_secret(&sync_group_key_account(key.epoch), &key.to_b64())?;
        let epoch = key.epoch;
        self.group_keys.insert(epoch, key);
        if make_active && epoch >= self.active_epoch {
            self.active_epoch = epoch;
            storage.set_active_key_epoch(epoch)?;
        }
        Ok(())
    }

    /// Generates a thumbnail-first `SyncedEntryPayload` from a local `Entry`.
    /// Excludes local file references unless `include_file_refs` is true.
    pub fn build_entry_payload(
        &self,
        storage: &Storage,
        entry: &Entry,
        include_file_refs: bool,
    ) -> Option<SyncedEntryPayload> {
        let latest = entry.latest_occurrence()?;
        let mut reps = Vec::new();
        for rep in &entry.representations {
            match &rep.payload {
                RepresentationPayload::PlainText { text } => {
                    reps.push(SyncedRepresentation::PlainText { text: text.clone() });
                }
                RepresentationPayload::Html { html } => {
                    reps.push(SyncedRepresentation::Html { html: html.clone() });
                }
                RepresentationPayload::Rtf { rtf } => {
                    reps.push(SyncedRepresentation::Rtf { rtf: rtf.clone() });
                }
                RepresentationPayload::ImageRef(att) => {
                    let thumb = storage
                        .attachments()
                        .read_bytes(&att.rel_path)
                        .ok()
                        .and_then(|bytes| make_thumbnail_png_b64(&bytes));
                    reps.push(SyncedRepresentation::ImageMeta(SyncedImageMeta {
                        attachment_id: att.attachment_id.clone(),
                        sha256: att.sha256.clone(),
                        byte_size: att.byte_size,
                        width: att.width,
                        height: att.height,
                        mime: att.mime.clone(),
                        thumbnail_png_b64: thumb,
                    }));
                }
                RepresentationPayload::FileList { files } if include_file_refs => {
                    reps.push(SyncedRepresentation::FileList {
                        files: files.clone(),
                    });
                }
                RepresentationPayload::FileList { .. }
                | RepresentationPayload::ImageBytes { .. } => {}
            }
        }
        if reps.is_empty() {
            return None;
        }
        Some(SyncedEntryPayload {
            entry_id: entry.id.0.clone(),
            kind: entry.kind,
            content_version: entry.content_version,
            payload_hash: entry.payload_hash.clone(),
            summary: entry.summary.clone(),
            char_count: entry.char_count,
            line_count: entry.line_count,
            byte_size: entry.byte_size,
            pinned: entry.pinned,
            favorited: entry.favorited,
            locked: entry.locked,
            is_sensitive: entry.is_sensitive,
            created_at: entry.created_at,
            last_copied_at: entry.last_copied_at,
            occurrence_id: latest.id.clone(),
            source_app: latest.app.clone(),
            source_method: latest.method,
            source_confidence: latest.confidence,
            origin_device_id: latest
                .origin_device_id
                .clone()
                .unwrap_or_else(|| self.identity.device_id.clone()),
            origin_device_name: latest
                .origin_device_name
                .clone()
                .unwrap_or_else(|| self.display_name.clone()),
            representations: reps,
            category_ids: entry.category_ids.clone(),
        })
    }

    pub fn encrypt_and_enqueue_op(
        &self,
        storage: &mut Storage,
        entity_id: &str,
        op: &SyncOp,
    ) -> Result<EncryptedEnvelope, SyncError> {
        let now = Utc::now();
        let clock = storage.next_logical_clock(&self.identity.device_id, now.timestamp_millis())?;
        let event_id = Uuid::now_v7().to_string();
        let plaintext = serde_json::to_vec(op)?;
        let key = self.active_group_key()?;
        let env = key.seal_event_envelope(
            crate::crypto::EnvelopeHeader {
                event_id: &event_id,
                origin_device_id: &self.identity.device_id,
                entity_id,
                op_kind: op.op_kind(),
                hlc_ts_ms: clock.ts_ms,
                hlc_counter: clock.counter,
            },
            &plaintext,
        )?;
        let envelope_json = serde_json::to_string(&env)?;
        storage.enqueue_outbox(&SyncOutboxRecord {
            event_id,
            origin_device_id: self.identity.device_id.clone(),
            entity_id: entity_id.to_string(),
            op_kind: op.op_kind().to_string(),
            hlc_ts_ms: clock.ts_ms,
            hlc_counter: clock.counter,
            protocol_version: SYNC_PROTOCOL_VERSION,
            key_epoch: key.epoch,
            envelope_json,
            status: "pending".to_string(),
            retry_count: 0,
            next_retry_at: None,
            created_at: now,
        })?;
        Ok(env)
    }

    pub fn build_batch_from_outbox(
        &self,
        storage: &Storage,
        target: &str,
        limit: usize,
    ) -> Result<Option<(SyncBatch, Vec<String>)>, SyncError> {
        let recs = storage.list_unacked_outbox_for_target(target, limit)?;
        if recs.is_empty() {
            return Ok(None);
        }
        let mut envelopes = Vec::with_capacity(recs.len());
        let mut ids = Vec::with_capacity(recs.len());
        for rec in recs {
            let env: EncryptedEnvelope = serde_json::from_str(&rec.envelope_json)?;
            ids.push(rec.event_id);
            envelopes.push(env);
        }
        let batch_id = Uuid::now_v7().to_string();
        let batch = SyncBatch::new(batch_id, self.identity.device_id.clone(), envelopes)?;
        Ok(Some((batch, ids)))
    }

    /// Rotates the active group key (`epoch + 1`) after revoking a peer, wraps it solely
    /// for remaining `Active` peers, persists to OS keyring, and enqueues `RotateKey`.
    pub fn rotate_group_key_after_revoke(
        &mut self,
        storage: &mut Storage,
        secrets: &dyn SecretStore,
        revoked_device_id: &str,
    ) -> Result<u64, SyncError> {
        storage.set_peer_status(revoked_device_id, PeerStatus::Revoked)?;
        let new_epoch = self.active_epoch.saturating_add(1);
        let new_key = GroupKey::generate(new_epoch)?;
        let peers = storage.list_sync_peers()?;
        let mut wrapped_keys = Vec::new();
        for peer in peers {
            if peer.status != PeerStatus::Active || peer.device_id == revoked_device_id {
                continue;
            }
            let dh_pub = decode_hex_32(&peer.dh_pubkey_hex)?;
            wrapped_keys.push(wrap_group_key_for_peer(
                &self.identity,
                &peer.device_id,
                &dh_pub,
                &new_key,
            )?);
        }
        // Enqueue RotateKey sealed with the PREVIOUS epoch so active peers can decrypt it
        // (and unwrap the new epoch key via their private X25519 key — revoked peer lacks
        // an entry in `wrapped_keys` and cannot decrypt anything sealed under `new_epoch`).
        let op = SyncOp::RotateKey {
            new_epoch,
            wrapped_keys,
        };
        self.encrypt_and_enqueue_op(storage, &self.identity.device_id.clone(), &op)?;
        self.install_group_key(storage, secrets, new_key, true)?;
        Ok(new_epoch)
    }

    /// Applies an incoming encrypted envelope idempotently with zero outbox echo.
    /// Enforces protocol version check, revocation gate, delete-wins tombstones, and LWW.
    pub fn apply_incoming_envelope(
        &mut self,
        storage: &mut Storage,
        secrets: &dyn SecretStore,
        env: &EncryptedEnvelope,
        channel: &str,
        is_live_lan_session: bool,
        allow_sensitive_receive: bool,
    ) -> Result<ApplyOutcome, SyncError> {
        if env.protocol_version != SYNC_PROTOCOL_VERSION {
            return Err(SyncError::UnsupportedProtocolVersion {
                found: env.protocol_version,
                expected: SYNC_PROTOCOL_VERSION,
            });
        }
        if env.origin_device_id == self.identity.device_id {
            return Ok(ApplyOutcome::Duplicate);
        }
        if storage.is_event_applied(&env.event_id)? {
            return Ok(ApplyOutcome::Duplicate);
        }
        if let Some(peer) = storage.get_sync_peer(&env.origin_device_id)?
            && peer.status == PeerStatus::Revoked
        {
            return Err(SyncError::UnauthorizedPeer(env.origin_device_id.clone()));
        }

        let key = self.group_key_for_epoch(env.key_epoch)?;
        let plaintext = key.open_event_envelope(env)?;
        let op: SyncOp = serde_json::from_slice(&plaintext)?;

        let now = Utc::now();
        storage.observe_remote_clock(env.hlc_ts_ms, env.hlc_counter, now.timestamp_millis())?;
        let incoming_clock = LogicalClockStamp {
            ts_ms: env.hlc_ts_ms,
            counter: env.hlc_counter,
            device_id: env.origin_device_id.clone(),
        };

        let outcome = match op {
            SyncOp::UpsertEntry(payload) => {
                if payload.is_sensitive && !allow_sensitive_receive {
                    storage.mark_event_applied(
                        &env.event_id,
                        &env.origin_device_id,
                        &payload.entry_id,
                        now,
                    )?;
                    return Ok(ApplyOutcome::IgnoredTombstoned);
                }
                if storage.has_tombstone(&payload.entry_id, "entry")? {
                    storage.mark_event_applied(
                        &env.event_id,
                        &env.origin_device_id,
                        &payload.entry_id,
                        now,
                    )?;
                    return Ok(ApplyOutcome::IgnoredTombstoned);
                }

                let mut reps = Vec::new();
                for sr in &payload.representations {
                    match sr {
                        SyncedRepresentation::PlainText { text } => {
                            reps.push(Representation::plain_text(text.clone()));
                        }
                        SyncedRepresentation::Html { html } => {
                            reps.push(Representation::html(html.clone()));
                        }
                        SyncedRepresentation::Rtf { rtf } => {
                            reps.push(Representation::rtf(rtf.clone()));
                        }
                        SyncedRepresentation::ImageMeta(meta) => {
                            let rel_path = format!(
                                "{}/{}.{}",
                                &meta.sha256[..2.min(meta.sha256.len())],
                                meta.sha256,
                                ext_from_mime(&meta.mime)
                            );
                            let exists = storage.attachments().read_bytes(&rel_path).is_ok();
                            if !exists {
                                storage.upsert_pending_attachment(&PendingAttachmentRecord {
                                    attachment_id: meta.attachment_id.clone(),
                                    sha256: meta.sha256.clone(),
                                    byte_size: meta.byte_size,
                                    width: meta.width,
                                    height: meta.height,
                                    mime: meta.mime.clone(),
                                    thumbnail_png_b64: meta.thumbnail_png_b64.clone(),
                                    source_channel: channel.to_string(),
                                    state: "metadata_only".to_string(),
                                    created_at: now,
                                })?;
                            }
                            reps.push(Representation::image_ref(ImageAttachment {
                                attachment_id: meta.attachment_id.clone(),
                                rel_path,
                                sha256: meta.sha256.clone(),
                                byte_size: meta.byte_size,
                                width: meta.width,
                                height: meta.height,
                                mime: meta.mime.clone(),
                            }));
                        }
                        SyncedRepresentation::FileList { files } => {
                            reps.push(Representation::file_list(files.clone()));
                        }
                    }
                }

                let occ = snipark_domain::Occurrence {
                    id: payload.occurrence_id.clone(),
                    entry_id: EntryId(payload.entry_id.clone()),
                    app: payload.source_app.clone(),
                    method: payload.source_method,
                    confidence: payload.source_confidence,
                    captured_at: payload.last_copied_at,
                    origin_device_id: Some(payload.origin_device_id.clone()),
                    origin_device_name: Some(payload.origin_device_name.clone()),
                };
                let entry = Entry {
                    id: EntryId(payload.entry_id.clone()),
                    kind: payload.kind,
                    content_version: payload.content_version,
                    payload_hash: payload.payload_hash.clone(),
                    summary: payload.summary.clone(),
                    char_count: payload.char_count,
                    line_count: payload.line_count,
                    byte_size: payload.byte_size,
                    pinned: payload.pinned,
                    favorited: payload.favorited,
                    locked: payload.locked,
                    is_sensitive: payload.is_sensitive,
                    created_at: payload.created_at,
                    last_copied_at: payload.last_copied_at,
                    representations: reps,
                    occurrences: vec![occ],
                    category_ids: payload.category_ids.clone(),
                    ocr_text: None,
                };
                storage.restore_entry(&entry)?;

                let peer_allows_rtp = storage
                    .get_sync_peer(&env.origin_device_id)?
                    .is_some_and(|p| p.status == PeerStatus::Active && p.real_time_paste);
                let real_time_candidate =
                    if is_live_lan_session && peer_allows_rtp && !payload.is_sensitive {
                        Some(RealTimePasteCandidate {
                            entry_id: EntryId(payload.entry_id.clone()),
                            origin_device_id: payload.origin_device_id.clone(),
                            origin_device_name: payload.origin_device_name.clone(),
                            captured_at: payload.last_copied_at,
                        })
                    } else {
                        None
                    };

                ApplyOutcome::Applied {
                    op_kind: "upsert_entry",
                    entity_id: payload.entry_id,
                    real_time_candidate,
                }
            }
            SyncOp::SetEntryFlag {
                entry_id,
                field,
                value,
            } => {
                if storage.has_tombstone(&entry_id, "entry")? {
                    storage.mark_event_applied(
                        &env.event_id,
                        &env.origin_device_id,
                        &entry_id,
                        now,
                    )?;
                    return Ok(ApplyOutcome::IgnoredTombstoned);
                }
                if !storage.try_advance_field_clock(
                    &entry_id,
                    field.field_name(),
                    &incoming_clock,
                )? {
                    storage.mark_event_applied(
                        &env.event_id,
                        &env.origin_device_id,
                        &entry_id,
                        now,
                    )?;
                    return Ok(ApplyOutcome::IgnoredStaleClock);
                }
                let eid = EntryId(entry_id.clone());
                match field {
                    EntryFlagField::Pinned => storage.set_pin(&eid, value)?,
                    EntryFlagField::Favorited => storage.set_favorite(&eid, value)?,
                    EntryFlagField::Locked => storage.set_lock(&eid, value)?,
                }
                ApplyOutcome::Applied {
                    op_kind: "set_entry_flag",
                    entity_id: entry_id,
                    real_time_candidate: None,
                }
            }
            SyncOp::SetEntryCategory {
                entry_id,
                category_id,
                present,
            } => {
                if storage.has_tombstone(&entry_id, "entry")?
                    || storage.has_tombstone(&category_id, "category")?
                {
                    storage.mark_event_applied(
                        &env.event_id,
                        &env.origin_device_id,
                        &entry_id,
                        now,
                    )?;
                    return Ok(ApplyOutcome::IgnoredTombstoned);
                }
                let field_key = format!("cat:{category_id}");
                if !storage.try_advance_field_clock(&entry_id, &field_key, &incoming_clock)? {
                    storage.mark_event_applied(
                        &env.event_id,
                        &env.origin_device_id,
                        &entry_id,
                        now,
                    )?;
                    return Ok(ApplyOutcome::IgnoredStaleClock);
                }
                let eid = EntryId(entry_id.clone());
                if present {
                    storage.add_entry_to_category(&eid, &category_id)?;
                } else {
                    storage.remove_entry_from_category(&eid, &category_id)?;
                }
                ApplyOutcome::Applied {
                    op_kind: "set_entry_category",
                    entity_id: entry_id,
                    real_time_candidate: None,
                }
            }
            SyncOp::UpsertCategory(cat) => {
                if storage.has_tombstone(&cat.id, "category")? {
                    storage.mark_event_applied(
                        &env.event_id,
                        &env.origin_device_id,
                        &cat.id,
                        now,
                    )?;
                    return Ok(ApplyOutcome::IgnoredTombstoned);
                }
                if !storage.try_advance_field_clock(&cat.id, "category_meta", &incoming_clock)? {
                    storage.mark_event_applied(
                        &env.event_id,
                        &env.origin_device_id,
                        &cat.id,
                        now,
                    )?;
                    return Ok(ApplyOutcome::IgnoredStaleClock);
                }
                storage.upsert_category_direct(&cat)?;
                ApplyOutcome::Applied {
                    op_kind: "upsert_category",
                    entity_id: cat.id,
                    real_time_candidate: None,
                }
            }
            SyncOp::DeleteCategory { category_id } => {
                storage.record_tombstone(&category_id, "category", &incoming_clock, now)?;
                let _ = storage.delete_custom_category(&category_id);
                ApplyOutcome::Applied {
                    op_kind: "delete_category",
                    entity_id: category_id,
                    real_time_candidate: None,
                }
            }
            SyncOp::DeleteEntryGlobal { entry_id } => {
                storage.record_tombstone(&entry_id, "entry", &incoming_clock, now)?;
                let _ = storage.delete_entry_if_exists_ignore_lock(&EntryId(entry_id.clone()))?;
                ApplyOutcome::Applied {
                    op_kind: "delete_entry_global",
                    entity_id: entry_id,
                    real_time_candidate: None,
                }
            }
            SyncOp::RotateKey {
                new_epoch,
                wrapped_keys,
            } => {
                let Some(wrapped) = wrapped_keys
                    .iter()
                    .find(|w| w.target_device_id == self.identity.device_id)
                else {
                    storage.mark_event_applied(
                        &env.event_id,
                        &env.origin_device_id,
                        &env.entity_id,
                        now,
                    )?;
                    return Err(SyncError::UnauthorizedPeer(
                        "device excluded from rotated group key".into(),
                    ));
                };
                let unwrapped =
                    unwrap_group_key_from_peer(&self.identity, &env.origin_device_id, wrapped)?;
                if unwrapped.epoch != new_epoch {
                    return Err(SyncError::Crypto("wrapped key epoch mismatch".into()));
                }
                self.install_group_key(storage, secrets, unwrapped, true)?;
                ApplyOutcome::KeyRotated { new_epoch }
            }
            SyncOp::FileTransferOffer {
                transfer_id,
                file_name,
                byte_size,
                sha256,
            } => {
                let safe_name = validate_safe_filename(&file_name)?;
                storage.upsert_file_transfer(&snipark_storage::FileTransferRecord {
                    transfer_id: transfer_id.clone(),
                    direction: "incoming".to_string(),
                    peer_device_id: env.origin_device_id.clone(),
                    file_name: safe_name,
                    byte_size,
                    sha256,
                    local_path: None,
                    status: "pending_confirm".to_string(),
                    error_msg: None,
                    created_at: now,
                })?;
                ApplyOutcome::Applied {
                    op_kind: "file_transfer_offer",
                    entity_id: transfer_id,
                    real_time_candidate: None,
                }
            }
        };

        storage.mark_event_applied(&env.event_id, &env.origin_device_id, &env.entity_id, now)?;
        Ok(outcome)
    }

    pub fn build_peer_record(
        device_id: String,
        display_name: String,
        signing_pubkey_hex: String,
        dh_pubkey_hex: String,
        fingerprint: String,
        last_addr: Option<String>,
    ) -> StoredPeer {
        StoredPeer {
            device_id,
            display_name,
            signing_pubkey_hex,
            dh_pubkey_hex,
            fingerprint,
            status: PeerStatus::Active,
            real_time_paste: false,
            paired_at: Utc::now(),
            last_seen_at: Some(Utc::now()),
            last_addr,
        }
    }

    pub fn verify_and_store_attachment(
        &self,
        storage: &mut Storage,
        meta: &SyncedImageMeta,
        key_epoch: u64,
        encrypted_blob: &[u8],
    ) -> Result<ImageAttachment, SyncError> {
        let key = self.group_key_for_epoch(key_epoch)?;
        let plaintext = key.open_attachment(&meta.sha256, encrypted_blob)?;
        let actual_sha = sha256_hex(&plaintext);
        if !actual_sha.eq_ignore_ascii_case(&meta.sha256) {
            return Err(SyncError::IntegrityMismatch {
                expected: meta.sha256.clone(),
                actual: actual_sha,
            });
        }
        let att =
            storage
                .attachments()
                .publish_image(&plaintext, meta.width, meta.height, &meta.mime)?;
        let _ = storage.set_pending_attachment_state(&att.attachment_id, "downloaded");
        Ok(att)
    }

    /// Reads a local attachment by SHA-256, verifies integrity, and seals it with the active group key.
    pub fn seal_attachment_for_peer(
        &self,
        storage: &Storage,
        sha256: &str,
        max_bytes: u64,
    ) -> Result<(u64, Vec<u8>), SyncError> {
        let rel = storage
            .find_attachment_rel_path_by_sha(sha256)?
            .ok_or_else(|| SyncError::FileTransfer("attachment not found locally".into()))?;
        let bytes = storage.attachments().read_bytes(&rel)?;
        if bytes.len() as u64 > max_bytes {
            return Err(SyncError::FileTransfer(format!(
                "attachment exceeds transfer cap ({} > {max_bytes} bytes)",
                bytes.len()
            )));
        }
        let actual = sha256_hex(&bytes);
        if !actual.eq_ignore_ascii_case(sha256) {
            return Err(SyncError::IntegrityMismatch {
                expected: sha256.to_string(),
                actual,
            });
        }
        let key = self.active_group_key()?;
        let sealed = key.seal_attachment(sha256, &bytes)?;
        Ok((key.epoch, sealed))
    }
}

fn ext_from_mime(mime: &str) -> &'static str {
    if mime.contains("jpeg") || mime.contains("jpg") {
        "jpg"
    } else if mime.contains("webp") {
        "webp"
    } else if mime.contains("gif") {
        "gif"
    } else {
        "png"
    }
}

fn make_thumbnail_png_b64(bytes: &[u8]) -> Option<String> {
    let img = image::load_from_memory(bytes).ok()?;
    let thumb = img.thumbnail(MAX_THUMBNAIL_EDGE_PX, MAX_THUMBNAIL_EDGE_PX);
    let mut out = Cursor::new(Vec::new());
    thumb.write_to(&mut out, ImageFormat::Png).ok()?;
    Some(B64.encode(out.into_inner()))
}
