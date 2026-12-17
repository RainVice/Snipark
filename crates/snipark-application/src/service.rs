use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Utc;
use serde::Serialize;
use uuid::Uuid;

use snipark_domain::{
    AppSettings, Category, ClipboardSnapshot, ContentKind, Entry, EntryId, IngestOutcome,
    KeybindingProfile, Representation, RepresentationPayload, ResolvedLocale, RetentionLimits,
    SourceApp, SourceConfidence, SourceMethod, build_summary, classify_representations,
    compute_payload_hash, current_platform_tag,
};
use snipark_storage::{
    ClearRange, EntryQuery, SecretStore, SourceFacet, Storage, StorageStats,
    secrets::TRANSLATION_API_KEY_ACCOUNT,
};
use snipark_translation::{OpenAiCompatibleTranslator, TranslationRequest, TranslationResponse};

use crate::error::AppError;
use crate::ports::{
    ClipboardWritePayload, PasteResult, PlatformClipboardBridge, TargetWindowContext,
};

const MAX_ECHO_RECORDS: usize = 16;
const ECHO_FALLBACK_WINDOW: Duration = Duration::from_secs(3);

#[derive(Debug, Clone)]
struct SelfWriteRecord {
    operation_token: String,
    sequence_number: Option<u64>,
    payload_hash: String,
    recorded_at: Instant,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct CaptureMetrics {
    pub total_captured: u64,
    pub total_deduplicated: u64,
    pub skipped_paused: u64,
    pub skipped_blacklisted: u64,
    pub skipped_sensitive: u64,
    pub skipped_self_write: u64,
    pub skipped_size_fuse: u64,
    pub read_failures: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiagnosticReport {
    pub app_name: String,
    pub app_version: String,
    pub platform: String,
    pub generated_at: String,
    pub entry_count: u64,
    pub attachment_count: u64,
    pub db_bytes: u64,
    pub attachments_bytes: u64,
    pub metrics: CaptureMetrics,
    pub skip_sensitive_enabled: bool,
    pub offline_only: bool,
    pub deduplicate_enabled: bool,
    pub blacklist_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetentionApplyResult {
    pub pruned_count: usize,
}

pub struct ClipboardService {
    storage: Mutex<Storage>,
    secrets: Arc<dyn SecretStore>,
    platform: Arc<dyn PlatformClipboardBridge>,
    translator: OpenAiCompatibleTranslator,
    settings_cache: Mutex<AppSettings>,
    self_writes: Mutex<VecDeque<SelfWriteRecord>>,
    last_deleted: Mutex<Option<Entry>>,
    metrics: Mutex<CaptureMetrics>,
}

impl ClipboardService {
    pub fn new(
        storage: Storage,
        secrets: Arc<dyn SecretStore>,
        platform: Arc<dyn PlatformClipboardBridge>,
    ) -> Result<Self, AppError> {
        let settings = storage.load_settings()?;
        Ok(Self {
            storage: Mutex::new(storage),
            secrets,
            platform,
            translator: OpenAiCompatibleTranslator::new(),
            settings_cache: Mutex::new(settings),
            self_writes: Mutex::new(VecDeque::with_capacity(MAX_ECHO_RECORDS)),
            last_deleted: Mutex::new(None),
            metrics: Mutex::new(CaptureMetrics::default()),
        })
    }

    pub fn platform(&self) -> &Arc<dyn PlatformClipboardBridge> {
        &self.platform
    }

    pub fn record_read_failure(&self) {
        if let Ok(mut m) = self.metrics.lock() {
            m.read_failures += 1;
        }
    }

    pub fn metrics(&self) -> CaptureMetrics {
        self.metrics.lock().map(|m| m.clone()).unwrap_or_default()
    }

    pub fn settings(&self) -> AppSettings {
        self.settings_cache
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default()
    }

    /// Unified single ingestion path (`doc/04-architecture.md` & `D04`):
    /// Used identically by OS clipboard listeners AND direct image producers (future screenshots).
    pub fn ingest(&self, snapshot: ClipboardSnapshot) -> Result<IngestOutcome, AppError> {
        if snapshot.representations.is_empty() {
            return Ok(IngestOutcome::SkippedEmpty);
        }

        let settings = self.settings();
        if settings.privacy.is_paused_at(snapshot.captured_at) {
            self.bump_metric(|m| m.skipped_paused += 1);
            return Ok(IngestOutcome::SkippedPaused);
        }

        let kind = classify_representations(&snapshot.representations);
        let payload_hash = compute_payload_hash(kind, &snapshot.representations);

        if self.is_self_write_echo(
            snapshot.operation_token.as_deref(),
            snapshot.sequence_number,
            &payload_hash,
        ) {
            self.bump_metric(|m| m.skipped_self_write += 1);
            return Ok(IngestOutcome::SkippedSelfWrite);
        }

        // D07: If skip_sensitive_content is ON, drop without persisting anywhere.
        // If OFF (default), continue and store with `is_sensitive = true` for downstream gates.
        if snapshot.is_sensitive && settings.privacy.skip_sensitive_content {
            self.bump_metric(|m| m.skipped_sensitive += 1);
            return Ok(IngestOutcome::SkippedSensitive);
        }

        if let Some(app) = &snapshot.source_app
            && settings
                .privacy
                .is_app_blacklisted(&app.app_key, &app.display_name)
        {
            self.bump_metric(|m| m.skipped_blacklisted += 1);
            return Ok(IngestOutcome::SkippedBlacklisted);
        }

        // Single-item size circuit breaker (08-settings.md & Q13)
        let total_bytes: u64 = snapshot
            .representations
            .iter()
            .map(Representation::byte_size)
            .sum();
        let limit_bytes = match kind {
            ContentKind::Image => settings.retention.max_image_bytes,
            _ => settings.retention.max_text_bytes,
        };
        if total_bytes > limit_bytes {
            self.bump_metric(|m| m.skipped_size_fuse += 1);
            return Ok(IngestOutcome::SkippedSizeExceeded {
                limit_bytes,
                actual_bytes: total_bytes,
            });
        }

        let (summary, char_count, line_count) =
            compute_entry_summary(kind, &snapshot.representations);
        if summary.is_empty() && kind != ContentKind::Image && kind != ContentKind::File {
            return Ok(IngestOutcome::SkippedEmpty);
        }

        let mut storage = self.storage.lock().map_err(|_| AppError::LockPoisoned)?;
        let (entry_id, deduplicated) = storage.store_captured_entry(
            kind,
            &payload_hash,
            &summary,
            char_count,
            line_count,
            total_bytes,
            snapshot.is_sensitive,
            snapshot.captured_at,
            snapshot.representations,
            snapshot.source_app.as_ref(),
            snapshot.source_method,
            snapshot.source_confidence,
            settings.deduplicate,
        )?;

        let _ = storage.apply_retention_limits(&settings.retention, snapshot.captured_at);
        drop(storage);

        if deduplicated {
            self.bump_metric(|m| m.total_deduplicated += 1);
            Ok(IngestOutcome::Deduplicated(entry_id))
        } else {
            self.bump_metric(|m| m.total_captured += 1);
            Ok(IngestOutcome::Created(entry_id))
        }
    }

    /// Registers an internal clipboard write so OS callbacks won't duplicate it into history.
    pub fn register_self_write(
        &self,
        operation_token: String,
        sequence_number: Option<u64>,
        payload_hash: String,
    ) {
        if let Ok(mut queue) = self.self_writes.lock() {
            if queue.len() >= MAX_ECHO_RECORDS {
                queue.pop_front();
            }
            queue.push_back(SelfWriteRecord {
                operation_token,
                sequence_number,
                payload_hash,
                recorded_at: Instant::now(),
            });
        }
    }

    fn is_self_write_echo(
        &self,
        operation_token: Option<&str>,
        sequence_number: Option<u64>,
        payload_hash: &str,
    ) -> bool {
        let Ok(mut queue) = self.self_writes.lock() else {
            return false;
        };
        let now = Instant::now();
        queue.retain(|r| now.duration_since(r.recorded_at) <= Duration::from_secs(15));

        if let Some(tok) = operation_token
            && let Some(pos) = queue.iter().position(|r| r.operation_token == tok)
        {
            queue.remove(pos);
            return true;
        }

        if let Some(seq) = sequence_number
            && let Some(pos) = queue
                .iter()
                .position(|r| r.sequence_number == Some(seq) && r.payload_hash == payload_hash)
        {
            queue.remove(pos);
            return true;
        }

        // Strict fallback when OS does not expose a sequence number: require BOTH identical
        // payload hash AND short arrival window, consuming the token once so subsequent external
        // copies of the same text ARE recorded as new source events (Q04 / Q15).
        if sequence_number.is_none()
            && let Some(pos) = queue.iter().position(|r| {
                r.payload_hash == payload_hash
                    && now.duration_since(r.recorded_at) <= ECHO_FALLBACK_WINDOW
            })
        {
            queue.remove(pos);
            return true;
        }

        false
    }

    pub fn query(&self, query: &EntryQuery) -> Result<Vec<Entry>, AppError> {
        let storage = self.storage.lock().map_err(|_| AppError::LockPoisoned)?;
        Ok(storage.query_entries(query)?)
    }

    pub fn get_entry(&self, id: &EntryId) -> Result<Option<Entry>, AppError> {
        let storage = self.storage.lock().map_err(|_| AppError::LockPoisoned)?;
        Ok(storage.get_entry(id)?)
    }

    pub fn read_image_bytes(&self, rel_path: &str) -> Result<Vec<u8>, AppError> {
        let storage = self.storage.lock().map_err(|_| AppError::LockPoisoned)?;
        Ok(storage.attachments().read_bytes(rel_path)?)
    }

    pub fn source_facets(&self) -> Result<Vec<SourceFacet>, AppError> {
        let storage = self.storage.lock().map_err(|_| AppError::LockPoisoned)?;
        Ok(storage.list_source_facets()?)
    }

    pub fn list_custom_categories(&self) -> Result<Vec<Category>, AppError> {
        let storage = self.storage.lock().map_err(|_| AppError::LockPoisoned)?;
        Ok(storage.list_custom_categories()?)
    }

    pub fn create_category(
        &self,
        name: &str,
        color_hex: &str,
        icon_name: &str,
    ) -> Result<Category, AppError> {
        let mut storage = self.storage.lock().map_err(|_| AppError::LockPoisoned)?;
        Ok(storage.create_custom_category(name, color_hex, icon_name)?)
    }

    pub fn rename_category(&self, id: &str, new_name: &str) -> Result<(), AppError> {
        let mut storage = self.storage.lock().map_err(|_| AppError::LockPoisoned)?;
        Ok(storage.rename_custom_category(id, new_name)?)
    }

    pub fn delete_category(&self, id: &str) -> Result<(), AppError> {
        let mut storage = self.storage.lock().map_err(|_| AppError::LockPoisoned)?;
        storage.delete_custom_category(id)?;
        // Also remove any category-specific hotkey binding (C08)
        let platform = current_platform_tag();
        let mut profile = storage.load_keybindings(platform)?;
        profile.remove_category_binding(id);
        storage.save_keybindings(&profile)?;
        Ok(())
    }

    pub fn assign_category(&self, entry_id: &EntryId, category_id: &str) -> Result<(), AppError> {
        let mut storage = self.storage.lock().map_err(|_| AppError::LockPoisoned)?;
        Ok(storage.add_entry_to_category(entry_id, category_id)?)
    }

    pub fn remove_category(&self, entry_id: &EntryId, category_id: &str) -> Result<(), AppError> {
        let mut storage = self.storage.lock().map_err(|_| AppError::LockPoisoned)?;
        Ok(storage.remove_entry_from_category(entry_id, category_id)?)
    }

    pub fn set_pin(&self, id: &EntryId, pinned: bool) -> Result<(), AppError> {
        let mut storage = self.storage.lock().map_err(|_| AppError::LockPoisoned)?;
        Ok(storage.set_pin(id, pinned)?)
    }

    pub fn set_favorite(&self, id: &EntryId, favorited: bool) -> Result<(), AppError> {
        let mut storage = self.storage.lock().map_err(|_| AppError::LockPoisoned)?;
        Ok(storage.set_favorite(id, favorited)?)
    }

    pub fn set_lock(&self, id: &EntryId, locked: bool) -> Result<(), AppError> {
        let mut storage = self.storage.lock().map_err(|_| AppError::LockPoisoned)?;
        Ok(storage.set_lock(id, locked)?)
    }

    pub fn reclassify(&self, id: &EntryId, kind: ContentKind) -> Result<(), AppError> {
        let mut storage = self.storage.lock().map_err(|_| AppError::LockPoisoned)?;
        Ok(storage.reclassify_entry(id, kind)?)
    }

    /// Saves edited text as a brand-new entry without impersonating the original source app.
    pub fn save_edited_as_new(&self, new_text: String) -> Result<IngestOutcome, AppError> {
        self.ingest(ClipboardSnapshot {
            representations: vec![Representation::plain_text(new_text)],
            captured_at: Utc::now(),
            source_app: Some(SourceApp {
                app_key: "app.snipark.editor".into(),
                display_name: "Snipark".into(),
                icon_key: None,
            }),
            source_method: SourceMethod::InternalAction,
            source_confidence: SourceConfidence::Exact,
            is_sensitive: false,
            operation_token: None,
            sequence_number: None,
        })
    }

    pub fn delete_entry_with_undo(&self, id: &EntryId) -> Result<Entry, AppError> {
        let mut storage = self.storage.lock().map_err(|_| AppError::LockPoisoned)?;
        let deleted = storage.delete_entry(id, false)?;
        drop(storage);
        if let Ok(mut slot) = self.last_deleted.lock() {
            *slot = Some(deleted.clone());
        }
        Ok(deleted)
    }

    pub fn undo_last_delete(&self) -> Result<EntryId, AppError> {
        let entry = {
            let mut slot = self
                .last_deleted
                .lock()
                .map_err(|_| AppError::LockPoisoned)?;
            slot.take().ok_or(AppError::NothingToUndo)?
        };
        let id = entry.id.clone();
        let mut storage = self.storage.lock().map_err(|_| AppError::LockPoisoned)?;
        storage.restore_entry(&entry)?;
        Ok(id)
    }

    pub fn has_undoable_delete(&self) -> bool {
        self.last_deleted
            .lock()
            .map(|s| s.is_some())
            .unwrap_or(false)
    }

    /// Copies an entry to the OS clipboard (with echo suppression) and optionally triggers paste.
    pub fn copy_or_paste_entry(
        &self,
        id: &EntryId,
        plain_only: bool,
        perform_paste: bool,
        target: Option<&TargetWindowContext>,
    ) -> Result<PasteResult, AppError> {
        let (entry, image_bytes) = {
            let storage = self.storage.lock().map_err(|_| AppError::LockPoisoned)?;
            let Some(entry) = storage.get_entry(id)? else {
                return Err(AppError::ClipboardFailed("entry not found".into()));
            };
            let img = entry
                .image_attachment()
                .and_then(|att| storage.attachments().read_bytes(&att.rel_path).ok());
            (entry, img)
        };

        let token = Uuid::new_v4().to_string();
        let mut plain_text = None;
        let mut html = None;
        let mut rtf = None;
        let mut file_paths = None;

        for rep in &entry.representations {
            match &rep.payload {
                RepresentationPayload::PlainText { text } => plain_text = Some(text.clone()),
                RepresentationPayload::Html { html: h } if !plain_only => html = Some(h.clone()),
                RepresentationPayload::Rtf { rtf: r } if !plain_only => rtf = Some(r.clone()),
                RepresentationPayload::FileList { files } if !plain_only => {
                    file_paths = Some(files.iter().map(|f| f.path.clone()).collect());
                }
                RepresentationPayload::FileList { files } if plain_only => {
                    plain_text = Some(
                        files
                            .iter()
                            .map(|f| f.path.as_str())
                            .collect::<Vec<_>>()
                            .join("\n"),
                    );
                }
                _ => {}
            }
        }

        let payload = ClipboardWritePayload {
            plain_text,
            html,
            rtf,
            image_png: if plain_only { None } else { image_bytes },
            file_paths,
            operation_token: token.clone(),
        };

        let receipt = match self.platform.write_clipboard(&payload, plain_only) {
            Ok(r) => r,
            Err(err) => return Ok(PasteResult::WriteFailed(err)),
        };

        self.register_self_write(
            receipt.operation_token,
            receipt.sequence_number,
            entry.payload_hash,
        );

        if perform_paste {
            Ok(self.platform.paste_into_target(target))
        } else {
            Ok(PasteResult::CopiedOnlyFallback("copy only".into()))
        }
    }

    /// Writes arbitrary plain text (e.g. translated text or preview selection) to the OS clipboard
    /// with echo suppression so it doesn't pollute history unless copied externally.
    pub fn copy_or_paste_text(
        &self,
        text: &str,
        perform_paste: bool,
        target: Option<&TargetWindowContext>,
    ) -> Result<PasteResult, AppError> {
        let token = Uuid::new_v4().to_string();
        let reps = vec![Representation::plain_text(text)];
        let kind = classify_representations(&reps);
        let hash = compute_payload_hash(kind, &reps);

        let payload = ClipboardWritePayload {
            plain_text: Some(text.to_string()),
            html: None,
            rtf: None,
            image_png: None,
            file_paths: None,
            operation_token: token,
        };

        let receipt = match self.platform.write_clipboard(&payload, true) {
            Ok(r) => r,
            Err(err) => return Ok(PasteResult::WriteFailed(err)),
        };
        self.register_self_write(receipt.operation_token, receipt.sequence_number, hash);

        if perform_paste {
            Ok(self.platform.paste_into_target(target))
        } else {
            Ok(PasteResult::CopiedOnlyFallback("copy only".into()))
        }
    }

    // ---- Settings, Retention, Blacklist, Pause ----

    pub fn preview_retention_prune(&self, limits: &RetentionLimits) -> Result<usize, AppError> {
        let storage = self.storage.lock().map_err(|_| AppError::LockPoisoned)?;
        Ok(storage.preview_retention_prune(limits, Utc::now())?)
    }

    pub fn update_settings(
        &self,
        new_settings: AppSettings,
        apply_prune: bool,
    ) -> Result<RetentionApplyResult, AppError> {
        let old = self.settings();
        if old.launch_at_login != new_settings.launch_at_login {
            let _ = self
                .platform
                .apply_launch_at_login(new_settings.launch_at_login);
        }

        let pruned_count = {
            let mut storage = self.storage.lock().map_err(|_| AppError::LockPoisoned)?;
            storage.save_settings(&new_settings)?;
            if apply_prune {
                storage.apply_retention_limits(&new_settings.retention, Utc::now())?
            } else {
                0
            }
        };

        if let Ok(mut cache) = self.settings_cache.lock() {
            *cache = new_settings;
        }
        Ok(RetentionApplyResult { pruned_count })
    }

    pub fn pause_capture(&self, minutes: Option<i64>) -> Result<(), AppError> {
        let mut settings = self.settings();
        match minutes {
            Some(m) => {
                settings.privacy.paused_indefinitely = false;
                settings.privacy.paused_until = Some(Utc::now() + chrono::Duration::minutes(m));
            }
            None => {
                settings.privacy.paused_indefinitely = true;
                settings.privacy.paused_until = None;
            }
        }
        let _ = self.update_settings(settings, false)?;
        Ok(())
    }

    pub fn resume_capture(&self) -> Result<(), AppError> {
        let mut settings = self.settings();
        settings.privacy.paused_indefinitely = false;
        settings.privacy.paused_until = None;
        let _ = self.update_settings(settings, false)?;
        Ok(())
    }

    pub fn add_to_blacklist(&self, app_identifier: &str) -> Result<(), AppError> {
        let trimmed = app_identifier.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        let mut settings = self.settings();
        if !settings
            .privacy
            .app_blacklist
            .iter()
            .any(|a| a.eq_ignore_ascii_case(trimmed))
        {
            settings.privacy.app_blacklist.push(trimmed.to_string());
            let _ = self.update_settings(settings, false)?;
        }
        Ok(())
    }

    pub fn preview_clear_range(&self, range: ClearRange) -> Result<usize, AppError> {
        let storage = self.storage.lock().map_err(|_| AppError::LockPoisoned)?;
        Ok(storage.preview_clear_range(range, Utc::now())?)
    }

    pub fn clear_range(&self, range: ClearRange) -> Result<usize, AppError> {
        let mut storage = self.storage.lock().map_err(|_| AppError::LockPoisoned)?;
        Ok(storage.clear_range(range, Utc::now())?)
    }

    // ---- Keybindings ----

    pub fn load_keybindings(&self) -> Result<KeybindingProfile, AppError> {
        let storage = self.storage.lock().map_err(|_| AppError::LockPoisoned)?;
        Ok(storage.load_keybindings(current_platform_tag())?)
    }

    pub fn save_keybindings(&self, profile: &KeybindingProfile) -> Result<(), AppError> {
        profile.validate(current_platform_tag())?;
        let mut storage = self.storage.lock().map_err(|_| AppError::LockPoisoned)?;
        Ok(storage.save_keybindings(profile)?)
    }

    // ---- Secrets & Translation ----

    pub fn save_translation_api_key(&self, api_key: &str) -> Result<(), AppError> {
        if api_key.trim().is_empty() {
            self.secrets.delete_secret(TRANSLATION_API_KEY_ACCOUNT)?;
        } else {
            self.secrets
                .set_secret(TRANSLATION_API_KEY_ACCOUNT, api_key.trim())?;
        }
        Ok(())
    }

    pub fn has_translation_api_key(&self) -> bool {
        self.secrets
            .get_secret(TRANSLATION_API_KEY_ACCOUNT)
            .ok()
            .flatten()
            .is_some_and(|s| !s.trim().is_empty())
    }

    pub fn translate_text(&self, req: TranslationRequest) -> Result<TranslationResponse, AppError> {
        let settings = self.settings().translation;
        let api_key = self
            .secrets
            .get_secret(TRANSLATION_API_KEY_ACCOUNT)
            .ok()
            .flatten();
        let resp = self
            .translator
            .translate(&settings, api_key.as_deref(), &req)?;
        Ok(resp)
    }

    pub fn test_translation_connection(
        &self,
        ui_locale: ResolvedLocale,
    ) -> Result<TranslationResponse, AppError> {
        let settings = self.settings().translation;
        let api_key = self
            .secrets
            .get_secret(TRANSLATION_API_KEY_ACCOUNT)
            .ok()
            .flatten();
        let resp = self
            .translator
            .test_connection(&settings, api_key.as_deref(), ui_locale)?;
        Ok(resp)
    }

    // ---- Storage Maintenance & Content-Free Diagnostics ----

    pub fn storage_stats(&self) -> Result<StorageStats, AppError> {
        let storage = self.storage.lock().map_err(|_| AppError::LockPoisoned)?;
        Ok(storage.storage_stats()?)
    }

    pub fn vacuum_and_clean(&self) -> Result<u64, AppError> {
        let mut storage = self.storage.lock().map_err(|_| AppError::LockPoisoned)?;
        Ok(storage.vacuum_and_clean()?)
    }

    pub fn release_idle_memory(&self) {
        if let Ok(storage) = self.storage.lock() {
            let _ = storage.release_idle_memory();
        }
    }

    pub fn shutdown_checkpoint(&self) {
        if let Ok(storage) = self.storage.lock() {
            let _ = storage.checkpoint_on_shutdown();
        }
    }

    pub fn export_diagnostic_report(&self) -> Result<DiagnosticReport, AppError> {
        let stats = self.storage_stats()?;
        let settings = self.settings();
        Ok(DiagnosticReport {
            app_name: "Snipark".to_string(),
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            platform: current_platform_tag().to_string(),
            generated_at: Utc::now().to_rfc3339(),
            entry_count: stats.entry_count,
            attachment_count: stats.attachment_count,
            db_bytes: stats.db_bytes,
            attachments_bytes: stats.attachments_bytes,
            metrics: self.metrics(),
            skip_sensitive_enabled: settings.privacy.skip_sensitive_content,
            offline_only: settings.translation.offline_only,
            deduplicate_enabled: settings.deduplicate,
            blacklist_count: settings.privacy.app_blacklist.len(),
        })
    }

    fn bump_metric(&self, f: impl FnOnce(&mut CaptureMetrics)) {
        if let Ok(mut m) = self.metrics.lock() {
            f(&mut m);
        }
    }
}

fn compute_entry_summary(
    kind: ContentKind,
    representations: &[Representation],
) -> (String, usize, usize) {
    match kind {
        ContentKind::Image => {
            let dims = representations.iter().find_map(|r| match &r.payload {
                RepresentationPayload::ImageBytes { width, height, .. } => Some((*width, *height)),
                RepresentationPayload::ImageRef(att) => Some((att.width, att.height)),
                _ => None,
            });
            let label = match dims {
                Some((w, h)) if w > 0 && h > 0 => format!("Image {w}×{h}"),
                _ => "Image".to_string(),
            };
            (label, 0, 0)
        }
        ContentKind::File => {
            let files = representations.iter().find_map(|r| match &r.payload {
                RepresentationPayload::FileList { files } => Some(files.as_slice()),
                _ => None,
            });
            match files {
                Some([single]) => (single.name.clone(), single.path.chars().count(), 1),
                Some(list) if !list.is_empty() => (
                    format!("{} (+{})", list[0].name, list.len() - 1),
                    0,
                    list.len(),
                ),
                _ => ("Files".to_string(), 0, 0),
            }
        }
        _ => {
            let text = representations
                .iter()
                .find_map(|r| match &r.payload {
                    RepresentationPayload::PlainText { text } => Some(text.as_str()),
                    _ => None,
                })
                .unwrap_or("");
            build_summary(text, 140)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use snipark_storage::MemorySecretStore;

    fn make_service() -> (tempfile::TempDir, ClipboardService) {
        let dir = tempfile::tempdir().unwrap();
        let storage = Storage::open(dir.path()).unwrap();
        let svc = ClipboardService::new(
            storage,
            Arc::new(MemorySecretStore::default()),
            Arc::new(crate::ports::NoopPlatformBridge),
        )
        .unwrap();
        (dir, svc)
    }

    /// M4 Image Ingestion Contract Test (Q15 / doc/04-architecture.md):
    /// Simulates a future screenshot producer handing a real PNG directly to `ingest`,
    /// then writing it to the system clipboard and receiving the OS callback (echo suppressed),
    /// then an external app copying the exact same image (records a second source occurrence,
    /// still 1 history row and 1 attachment file on disk!).
    #[test]
    fn m4_image_ingest_contract_test_q15() {
        let (_dir, svc) = make_service();

        // Build a real valid 4x4 PNG in memory
        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([24, 84, 180, 255]));
        let mut png_bytes = Vec::new();
        img.write_to(
            &mut std::io::Cursor::new(&mut png_bytes),
            image::ImageFormat::Png,
        )
        .unwrap();

        // 1. Producer calls unified ingest directly
        let outcome1 = svc
            .ingest(ClipboardSnapshot {
                representations: vec![Representation::image_bytes(
                    png_bytes.clone(),
                    4,
                    4,
                    "image/png",
                )],
                captured_at: Utc::now(),
                source_app: Some(SourceApp {
                    app_key: "app.snipark.capture".into(),
                    display_name: "Snipark".into(),
                    icon_key: None,
                }),
                source_method: SourceMethod::InternalAction,
                source_confidence: SourceConfidence::Exact,
                is_sensitive: false,
                operation_token: None,
                sequence_number: None,
            })
            .unwrap();
        let entry_id = match outcome1 {
            IngestOutcome::Created(id) => id,
            other => panic!("expected Created, got {other:?}"),
        };

        // 2. Copy to system clipboard & simulate OS callback echo
        let _ = svc
            .copy_or_paste_entry(&entry_id, false, false, None)
            .unwrap();
        let echo_outcome = svc
            .ingest(ClipboardSnapshot {
                representations: vec![Representation::image_bytes(
                    png_bytes.clone(),
                    4,
                    4,
                    "image/png",
                )],
                captured_at: Utc::now(),
                source_app: Some(SourceApp {
                    app_key: "app.snipark".into(),
                    display_name: "Snipark".into(),
                    icon_key: None,
                }),
                source_method: SourceMethod::ClipboardOwner,
                source_confidence: SourceConfidence::Exact,
                is_sensitive: false,
                operation_token: None,
                sequence_number: None,
            })
            .unwrap();
        assert_eq!(echo_outcome, IngestOutcome::SkippedSelfWrite);

        // 3. External app copies the exact same image -> deduplicates & appends second source!
        let ext_outcome = svc
            .ingest(ClipboardSnapshot {
                representations: vec![Representation::image_bytes(png_bytes, 4, 4, "image/png")],
                captured_at: Utc::now(),
                source_app: Some(SourceApp {
                    app_key: "com.apple.Preview".into(),
                    display_name: "Preview".into(),
                    icon_key: None,
                }),
                source_method: SourceMethod::PasteboardDeclared,
                source_confidence: SourceConfidence::Exact,
                is_sensitive: false,
                operation_token: None,
                sequence_number: None,
            })
            .unwrap();
        assert_eq!(ext_outcome, IngestOutcome::Deduplicated(entry_id.clone()));

        let all = svc.query(&EntryQuery::default()).unwrap();
        assert_eq!(all.len(), 1, "must keep exactly one history entry");
        assert_eq!(
            all[0].occurrences.len(),
            2,
            "must record external source occurrence"
        );
        let stats = svc.storage_stats().unwrap();
        assert_eq!(
            stats.attachment_count, 1,
            "must store exactly one valid attachment"
        );
    }

    /// Q12 Privacy dual-mode test + Q13 Size fuse test
    #[test]
    fn privacy_sensitive_toggle_and_size_circuit_breaker() {
        let (_dir, svc) = make_service();

        // Default (skip_sensitive_content = false): records and sets is_sensitive = true
        let r1 = svc
            .ingest(ClipboardSnapshot {
                representations: vec![Representation::plain_text("s3cr3t-password-1")],
                captured_at: Utc::now(),
                source_app: None,
                source_method: SourceMethod::ClipboardOwner,
                source_confidence: SourceConfidence::Exact,
                is_sensitive: true,
                operation_token: None,
                sequence_number: None,
            })
            .unwrap();
        let id1 = match r1 {
            IngestOutcome::Created(id) => id,
            other => panic!("expected Created, got {other:?}"),
        };
        assert!(svc.get_entry(&id1).unwrap().unwrap().is_sensitive);

        // Turn ON skip_sensitive_content -> skipped completely
        let mut s = svc.settings();
        s.privacy.skip_sensitive_content = true;
        s.retention.max_text_bytes = 32; // small fuse for testing
        svc.update_settings(s, false).unwrap();

        let r2 = svc
            .ingest(ClipboardSnapshot {
                representations: vec![Representation::plain_text("s3cr3t-password-2")],
                captured_at: Utc::now(),
                source_app: None,
                source_method: SourceMethod::ClipboardOwner,
                source_confidence: SourceConfidence::Exact,
                is_sensitive: true,
                operation_token: None,
                sequence_number: None,
            })
            .unwrap();
        assert_eq!(r2, IngestOutcome::SkippedSensitive);

        // Exceed single-item text fuse -> skipped cleanly without crashing
        let r3 = svc
            .ingest(ClipboardSnapshot {
                representations: vec![Representation::plain_text("x".repeat(64))],
                captured_at: Utc::now(),
                source_app: None,
                source_method: SourceMethod::ClipboardOwner,
                source_confidence: SourceConfidence::Exact,
                is_sensitive: false,
                operation_token: None,
                sequence_number: None,
            })
            .unwrap();
        assert!(matches!(r3, IngestOutcome::SkippedSizeExceeded { .. }));
    }

    #[test]
    fn delete_undo_and_lock_protection() {
        let (_dir, svc) = make_service();
        let outcome = svc
            .ingest(ClipboardSnapshot {
                representations: vec![Representation::plain_text("keep me safe")],
                captured_at: Utc::now(),
                source_app: None,
                source_method: SourceMethod::Unknown,
                source_confidence: SourceConfidence::Unknown,
                is_sensitive: false,
                operation_token: None,
                sequence_number: None,
            })
            .unwrap();
        let id = match outcome {
            IngestOutcome::Created(id) => id,
            _ => unreachable!(),
        };

        svc.set_lock(&id, true).unwrap();
        assert!(svc.delete_entry_with_undo(&id).is_err());

        svc.set_lock(&id, false).unwrap();
        svc.delete_entry_with_undo(&id).unwrap();
        assert!(svc.get_entry(&id).unwrap().is_none());

        svc.undo_last_delete().unwrap();
        assert!(svc.get_entry(&id).unwrap().is_some());
    }

    #[test]
    fn retention_prune_preview_protects_pinned_favorites_and_categorized() {
        let (_dir, svc) = make_service();
        let mut ids = Vec::new();
        for i in 0..5 {
            let out = svc
                .ingest(ClipboardSnapshot {
                    representations: vec![Representation::plain_text(format!("item-{i}"))],
                    captured_at: Utc::now() + chrono::Duration::seconds(i),
                    source_app: None,
                    source_method: SourceMethod::Unknown,
                    source_confidence: SourceConfidence::Unknown,
                    is_sensitive: false,
                    operation_token: None,
                    sequence_number: None,
                })
                .unwrap();
            if let IngestOutcome::Created(id) = out {
                ids.push(id);
            }
        }
        // Protect oldest two via favorite & custom category
        svc.set_favorite(&ids[0], true).unwrap();
        let cat = svc.create_category("Keep", "#1854B4", "tag").unwrap();
        svc.assign_category(&ids[1], &cat.id).unwrap();

        // Lower max_entries to 1 -> only 2 of the 3 unprotected items should be pruned
        let mut next = svc.settings();
        next.retention.max_entries = Some(1);
        let preview = svc.preview_retention_prune(&next.retention).unwrap();
        assert_eq!(preview, 2);

        let res = svc.update_settings(next, true).unwrap();
        assert_eq!(res.pruned_count, 2);
        assert!(svc.get_entry(&ids[0]).unwrap().is_some());
        assert!(svc.get_entry(&ids[1]).unwrap().is_some());
        assert!(svc.get_entry(&ids[4]).unwrap().is_some());
    }

    #[test]
    fn diagnostic_report_never_contains_clipboard_content_or_secrets() {
        let (_dir, svc) = make_service();
        svc.save_translation_api_key("sk-super-secret-token-999")
            .unwrap();
        let secret_text = "CONFIDENTIAL_CLIPBOARD_PAYLOAD_XYZ";
        svc.ingest(ClipboardSnapshot {
            representations: vec![Representation::plain_text(secret_text)],
            captured_at: Utc::now(),
            source_app: None,
            source_method: SourceMethod::ClipboardOwner,
            source_confidence: SourceConfidence::Exact,
            is_sensitive: true,
            operation_token: None,
            sequence_number: None,
        })
        .unwrap();

        let report = svc.export_diagnostic_report().unwrap();
        let json = serde_json::to_string(&report).unwrap();
        assert!(!json.contains(secret_text));
        assert!(!json.contains("sk-super-secret-token-999"));
        assert_eq!(report.entry_count, 1);
    }
}
