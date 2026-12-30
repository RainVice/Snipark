use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use chrono::{Local, NaiveTime, TimeZone, Utc};
use serde::Serialize;
use uuid::Uuid;

use snipark_domain::{
    AppSettings, Category, ClipboardSnapshot, ContentKind, Entry, EntryId, FileRef, IngestOutcome,
    KeybindingProfile, Representation, RepresentationPayload, ResolvedLocale, RetentionLimits,
    SourceApp, SourceConfidence, SourceMethod, TranslationSettings, build_summary,
    classify_representations, compute_payload_hash, current_platform_tag,
};
use snipark_storage::{
    ClearRange, EntryQuery, LocalUsageStats, NewCapturedEntry, SecretStore, SourceFacet, Storage,
    StorageStats, secrets::TRANSLATION_API_KEY_ACCOUNT,
};
use snipark_translation::{OpenAiCompatibleTranslator, TranslationRequest, TranslationResponse};

use crate::error::AppError;
use crate::ports::{
    ClipboardWritePayload, PasteResult, PlatformClipboardBridge, TargetInputKind,
    TargetWindowContext,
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

/// Raw image attachment bytes paired with dimensions and version for decoupled consumers.
#[derive(Debug, Clone)]
pub struct EntryImagePayload {
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub content_version: u64,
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

    fn storage(&self) -> Result<MutexGuard<'_, Storage>, AppError> {
        self.storage.lock().map_err(|_| AppError::LockPoisoned)
    }

    fn translation_api_key(&self) -> Option<String> {
        self.secrets
            .get_secret(TRANSLATION_API_KEY_ACCOUNT)
            .ok()
            .flatten()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    pub fn platform(&self) -> &Arc<dyn PlatformClipboardBridge> {
        &self.platform
    }

    pub fn secret_store(&self) -> Arc<dyn SecretStore> {
        self.secrets.clone()
    }

    pub fn translator(&self) -> OpenAiCompatibleTranslator {
        self.translator.clone()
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

    pub fn with_storage<R>(&self, f: impl FnOnce(&Storage) -> R) -> Result<R, AppError> {
        let guard = self.storage()?;
        Ok(f(&guard))
    }

    pub fn with_storage_mut<R>(&self, f: impl FnOnce(&mut Storage) -> R) -> Result<R, AppError> {
        let mut guard = self.storage()?;
        Ok(f(&mut guard))
    }

    /// Writes a remote-synced entry into the OS clipboard with self-write echo suppression
    /// so it never re-enters history or re-broadcasts (`doc/11-sync.md` S05).
    pub fn write_entry_for_remote_paste(&self, id: &EntryId) -> Result<bool, AppError> {
        let res = self.copy_or_paste_entry(id, false, false, None)?;
        Ok(!matches!(res, PasteResult::WriteFailed(_)))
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

        let mut storage = self.storage()?;
        let (entry_id, deduplicated) = storage.store_captured_entry(NewCapturedEntry {
            kind,
            payload_hash: &payload_hash,
            summary: &summary,
            char_count,
            line_count,
            byte_size: total_bytes,
            is_sensitive: snapshot.is_sensitive,
            captured_at: snapshot.captured_at,
            representations: snapshot.representations,
            source_app: snapshot.source_app.as_ref(),
            source_method: snapshot.source_method,
            source_confidence: snapshot.source_confidence,
            deduplicate: settings.deduplicate,
        })?;

        if let Err(err) = storage.apply_retention_limits(&settings.retention, snapshot.captured_at)
        {
            tracing::warn!("post-ingest retention prune failed: {err}");
        }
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
        Ok(self.storage()?.query_entries(query)?)
    }

    pub fn get_entry(&self, id: &EntryId) -> Result<Option<Entry>, AppError> {
        Ok(self.storage()?.get_entry(id)?)
    }

    pub fn source_facets(&self) -> Result<Vec<SourceFacet>, AppError> {
        Ok(self.storage()?.list_source_facets()?)
    }

    pub fn list_custom_categories(&self) -> Result<Vec<Category>, AppError> {
        Ok(self.storage()?.list_custom_categories()?)
    }

    pub fn create_category(
        &self,
        name: &str,
        color_hex: &str,
        icon_name: &str,
    ) -> Result<Category, AppError> {
        Ok(self
            .storage()?
            .create_custom_category(name, color_hex, icon_name)?)
    }

    pub fn rename_category(&self, id: &str, new_name: &str) -> Result<(), AppError> {
        Ok(self.storage()?.rename_custom_category(id, new_name)?)
    }

    pub fn delete_category(&self, id: &str) -> Result<(), AppError> {
        let mut storage = self.storage()?;
        storage.delete_custom_category(id)?;
        // Also remove any category-specific hotkey binding (C08)
        let platform = current_platform_tag();
        let mut profile = storage.load_keybindings(platform)?;
        profile.remove_category_binding(id);
        storage.save_keybindings(&profile)?;
        Ok(())
    }

    pub fn assign_category(&self, entry_id: &EntryId, category_id: &str) -> Result<(), AppError> {
        Ok(self
            .storage()?
            .add_entry_to_category(entry_id, category_id)?)
    }

    pub fn remove_category(&self, entry_id: &EntryId, category_id: &str) -> Result<(), AppError> {
        Ok(self
            .storage()?
            .remove_entry_from_category(entry_id, category_id)?)
    }

    pub fn set_pin(&self, id: &EntryId, pinned: bool) -> Result<(), AppError> {
        Ok(self.storage()?.set_pin(id, pinned)?)
    }

    pub fn set_favorite(&self, id: &EntryId, favorited: bool) -> Result<(), AppError> {
        Ok(self.storage()?.set_favorite(id, favorited)?)
    }

    pub fn set_lock(&self, id: &EntryId, locked: bool) -> Result<(), AppError> {
        Ok(self.storage()?.set_lock(id, locked)?)
    }

    pub fn reclassify(&self, id: &EntryId, kind: ContentKind) -> Result<(), AppError> {
        Ok(self.storage()?.reclassify_entry(id, kind)?)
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
        let mut storage = self.storage()?;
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
        self.storage()?.restore_entry(&entry)?;
        Ok(id)
    }

    /// Copies an entry to the OS clipboard (with echo suppression) and optionally triggers paste.
    ///
    /// Smart target-aware routing when `perform_paste` is true:
    /// - `TargetInputKind::PlainTextOnly` (terminals, Notepad, Win32 Edit, URL/search bars):
    ///   converts `Image` and `File` entries into their local filesystem path(s) as Unicode text.
    /// - `TargetInputKind::FileManager` (Explorer / Finder):
    ///   attaches the local `.png` attachment path in `file_paths` alongside `image_png` so
    ///   screenshots can be pasted directly as files into folders.
    /// - `plain_only == true` (`Shift+Enter`): always outputs plain text (local attachment path for
    ///   images, newline-separated paths for files, stripped plain text for rich text).
    pub fn copy_or_paste_entry(
        &self,
        id: &EntryId,
        plain_only: bool,
        perform_paste: bool,
        target: Option<&TargetWindowContext>,
    ) -> Result<PasteResult, AppError> {
        let (entry, image_bytes, image_disk_path) = {
            let storage = self.storage()?;
            let Some(entry) = storage.get_entry(id)? else {
                return Err(AppError::ClipboardFailed("entry not found".into()));
            };
            let img_att = entry.image_attachment();
            let img = img_att.and_then(|att| storage.attachments().read_bytes(&att.rel_path).ok());
            let img_path = img_att
                .and_then(|att| storage.attachments().resolve_path(&att.rel_path).ok())
                .filter(|p| p.exists())
                .map(|p| p.to_string_lossy().into_owned());
            (entry, img, img_path)
        };

        let target_kind = if perform_paste {
            match target {
                Some(t)
                    if !plain_only
                        && t.input_kind == TargetInputKind::RichOrUnknown
                        && matches!(entry.kind, ContentKind::Image | ContentKind::File) =>
                {
                    self.platform.refine_target_input_kind(t)
                }
                Some(t) => t.input_kind,
                None => TargetInputKind::RichOrUnknown,
            }
        } else {
            TargetInputKind::RichOrUnknown
        };
        let force_path_for_media =
            plain_only || (perform_paste && target_kind == TargetInputKind::PlainTextOnly);

        let token = Uuid::new_v4().to_string();
        let mut plain_text = None;
        let mut html = None;
        let mut rtf = None;
        let mut file_paths: Option<Vec<String>> = None;

        for rep in &entry.representations {
            match &rep.payload {
                RepresentationPayload::PlainText { text } => plain_text = Some(text.clone()),
                RepresentationPayload::Html { html: h } if !plain_only => html = Some(h.clone()),
                RepresentationPayload::Rtf { rtf: r } if !plain_only => rtf = Some(r.clone()),
                RepresentationPayload::FileList { files } if !force_path_for_media => {
                    file_paths = Some(files.iter().map(|f| f.path.clone()).collect());
                }
                RepresentationPayload::FileList { files } if force_path_for_media => {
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

        let mut image_png = None;
        let mut effective_plain_only = plain_only;
        if let Some(bytes) = image_bytes {
            if force_path_for_media {
                if let Some(path) = image_disk_path {
                    plain_text = Some(path);
                    effective_plain_only = true;
                } else if !plain_only {
                    // Fallback to image payload if disk attachment path is unavailable
                    image_png = Some(bytes);
                }
            } else {
                image_png = Some(bytes);
                if target_kind == TargetInputKind::FileManager
                    && file_paths.is_none()
                    && let Some(path) = image_disk_path
                {
                    file_paths = Some(vec![path]);
                }
            }
        } else if force_path_for_media && file_paths.is_none() && plain_text.is_some() {
            effective_plain_only = true;
        }

        let echo_hash = if effective_plain_only
            && image_png.is_none()
            && file_paths.is_none()
            && let Some(ref text) = plain_text
        {
            let reps = vec![Representation::plain_text(text.as_str())];
            compute_payload_hash(classify_representations(&reps), &reps)
        } else if let Some(ref paths) = file_paths
            && entry.kind == ContentKind::Image
        {
            let files: Vec<FileRef> = paths
                .iter()
                .map(|p| {
                    let name = std::path::Path::new(p)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or(p)
                        .to_string();
                    FileRef {
                        path: p.clone(),
                        name,
                    }
                })
                .collect();
            let reps = vec![Representation::file_list(files)];
            compute_payload_hash(ContentKind::File, &reps)
        } else {
            entry.payload_hash.clone()
        };

        let payload = ClipboardWritePayload {
            plain_text,
            html,
            rtf,
            image_png,
            file_paths,
            operation_token: token.clone(),
        };

        let receipt = match self
            .platform
            .write_clipboard(&payload, effective_plain_only)
        {
            Ok(r) => r,
            Err(err) => return Ok(PasteResult::WriteFailed(err)),
        };

        self.register_self_write(
            receipt.operation_token.clone(),
            receipt.sequence_number,
            echo_hash.clone(),
        );
        if echo_hash != entry.payload_hash {
            self.register_self_write(
                receipt.operation_token,
                receipt.sequence_number,
                entry.payload_hash,
            );
        }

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

    /// Unified producer-agnostic image ingestion contract (`doc/04-architecture.md` & `D04`):
    /// ingests image bytes via the single `ingest` path with `SourceMethod::InternalAction`,
    /// and optionally writes the PNG to the OS clipboard with self-write echo suppression so
    /// copying a screenshot produces exactly one history entry.
    pub fn ingest_internal_image(
        &self,
        png_bytes: Vec<u8>,
        width: u32,
        height: u32,
        source_app_key: &str,
        source_display_name: &str,
        write_to_clipboard: bool,
    ) -> Result<(Option<EntryId>, bool), AppError> {
        let rep = Representation::image_bytes(png_bytes.clone(), width, height, "image/png");
        let payload_hash = compute_payload_hash(ContentKind::Image, std::slice::from_ref(&rep));
        let snapshot = ClipboardSnapshot {
            representations: vec![rep],
            captured_at: Utc::now(),
            source_app: Some(SourceApp {
                app_key: source_app_key.to_string(),
                display_name: source_display_name.to_string(),
                icon_key: None,
            }),
            source_method: SourceMethod::InternalAction,
            source_confidence: SourceConfidence::Exact,
            is_sensitive: false,
            sequence_number: None,
            operation_token: None,
        };
        let entry_id = match self.ingest(snapshot)? {
            IngestOutcome::Created(id) | IngestOutcome::Deduplicated(id) => Some(id),
            _ => None,
        };

        let mut clipboard_written = false;
        if write_to_clipboard {
            let token = Uuid::new_v4().to_string();
            let payload = ClipboardWritePayload {
                plain_text: None,
                html: None,
                rtf: None,
                image_png: Some(png_bytes),
                file_paths: None,
                operation_token: token,
            };
            let receipt = self
                .platform
                .write_clipboard(&payload, false)
                .map_err(AppError::ClipboardFailed)?;
            self.register_self_write(
                receipt.operation_token,
                receipt.sequence_number,
                payload_hash,
            );
            clipboard_written = true;
        }
        Ok((entry_id, clipboard_written))
    }

    /// Reads the stored raw image attachment bytes for an entry so external UI coordinators
    /// (e.g. pin / re-annotate / OCR) stay decoupled from storage internals.
    pub fn read_entry_image_bytes(
        &self,
        id: &EntryId,
    ) -> Result<Option<EntryImagePayload>, AppError> {
        let storage = self.storage()?;
        let Some(entry) = storage.get_entry(id)? else {
            return Ok(None);
        };
        let Some(att) = entry.image_attachment() else {
            return Ok(None);
        };
        let bytes = storage.attachments().read_bytes(&att.rel_path)?;
        Ok(Some(EntryImagePayload {
            bytes,
            width: att.width,
            height: att.height,
            content_version: entry.content_version,
        }))
    }

    /// Attaches derived OCR text strictly matched to `(entry_id, expected_version)`.
    /// Returns `Ok(false)` when dropped due to entry deletion or version mismatch.
    pub fn attach_ocr_text(
        &self,
        entry_id: &EntryId,
        expected_version: u64,
        text: &str,
        engine_id: &str,
    ) -> Result<bool, AppError> {
        Ok(self
            .storage()?
            .save_ocr_result(entry_id, expected_version, text, engine_id)?)
    }

    // ---- Settings, Retention, Blacklist, Pause ----

    pub fn preview_retention_prune(&self, limits: &RetentionLimits) -> Result<usize, AppError> {
        Ok(self
            .storage()?
            .preview_retention_prune(limits, Utc::now())?)
    }

    pub fn update_settings(
        &self,
        new_settings: AppSettings,
        apply_prune: bool,
    ) -> Result<RetentionApplyResult, AppError> {
        let old = self.settings();
        if old.launch_at_login != new_settings.launch_at_login {
            self.platform
                .apply_launch_at_login(new_settings.launch_at_login)
                .map_err(AppError::Platform)?;
        }

        let pruned_count = {
            let mut storage = self.storage()?;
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
        Ok(self.storage()?.preview_clear_range(range, Utc::now())?)
    }

    pub fn clear_range(&self, range: ClearRange) -> Result<usize, AppError> {
        Ok(self.storage()?.clear_range(range, Utc::now())?)
    }

    // ---- Keybindings ----

    pub fn load_keybindings(&self) -> Result<KeybindingProfile, AppError> {
        Ok(self.storage()?.load_keybindings(current_platform_tag())?)
    }

    pub fn save_keybindings(&self, profile: &KeybindingProfile) -> Result<(), AppError> {
        profile.validate(current_platform_tag())?;
        Ok(self.storage()?.save_keybindings(profile)?)
    }

    // ---- Secrets & Translation ----

    pub fn save_translation_api_key(&self, api_key: &str) -> Result<(), AppError> {
        if api_key.trim().is_empty() {
            self.clear_translation_api_key()
        } else {
            self.secrets
                .set_secret(TRANSLATION_API_KEY_ACCOUNT, api_key.trim())?;
            Ok(())
        }
    }

    pub fn clear_translation_api_key(&self) -> Result<(), AppError> {
        self.secrets.delete_secret(TRANSLATION_API_KEY_ACCOUNT)?;
        Ok(())
    }

    pub fn has_translation_api_key(&self) -> bool {
        self.translation_api_key().is_some()
    }

    pub fn translate_text(&self, req: TranslationRequest) -> Result<TranslationResponse, AppError> {
        let settings = self.settings().translation;
        let api_key = self.translation_api_key();
        let resp = self
            .translator
            .translate(&settings, api_key.as_deref(), &req)?;
        Ok(resp)
    }

    /// Tests connectivity against live unsaved `draft` translation settings, falling back to the
    /// stored OS secret when `api_key_override` is `None` or blank.
    pub fn test_translation_connection_draft(
        &self,
        draft: &TranslationSettings,
        api_key_override: Option<&str>,
        ui_locale: ResolvedLocale,
    ) -> Result<TranslationResponse, AppError> {
        let trimmed_override = api_key_override.map(str::trim).filter(|k| !k.is_empty());
        let stored = if trimmed_override.is_none() {
            self.translation_api_key()
        } else {
            None
        };
        let effective_key = trimmed_override.or(stored.as_deref());
        let resp = self
            .translator
            .test_connection(draft, effective_key, ui_locale)?;
        Ok(resp)
    }

    pub fn test_translation_connection(
        &self,
        ui_locale: ResolvedLocale,
    ) -> Result<TranslationResponse, AppError> {
        let settings = self.settings().translation;
        self.test_translation_connection_draft(&settings, None, ui_locale)
    }

    // ---- Storage Maintenance & Content-Free Diagnostics ----

    pub fn storage_stats(&self) -> Result<StorageStats, AppError> {
        Ok(self.storage()?.storage_stats()?)
    }

    pub fn local_usage_stats(&self, phrase_limit: usize) -> Result<LocalUsageStats, AppError> {
        let today = Local::now().date_naive();
        let today_start_utc = Local
            .from_local_datetime(&today.and_time(NaiveTime::MIN))
            .earliest()
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(|| Utc::now() - chrono::Duration::hours(24));
        Ok(self
            .storage()?
            .local_usage_stats(today_start_utc, phrase_limit)?)
    }

    pub fn vacuum_and_clean(&self) -> Result<u64, AppError> {
        Ok(self.storage()?.vacuum_and_clean()?)
    }

    pub fn release_idle_memory(&self) {
        if let Ok(mut last_deleted) = self.last_deleted.lock() {
            *last_deleted = None;
        }
        self.translator.release_idle_memory();
        if let Ok(storage) = self.storage.lock()
            && let Err(err) = storage.release_idle_memory()
        {
            tracing::warn!("idle storage memory trim failed: {err}");
        }
    }

    pub fn shutdown_checkpoint(&self) {
        if let Ok(storage) = self.storage.lock()
            && let Err(err) = storage.checkpoint_on_shutdown()
        {
            tracing::warn!("shutdown WAL checkpoint failed: {err}");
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

    #[test]
    fn smart_paste_routes_images_and_files_by_target_input_kind() {
        #[derive(Default)]
        struct RecordingBridge {
            writes: Mutex<Vec<(ClipboardWritePayload, bool)>>,
        }

        impl PlatformClipboardBridge for RecordingBridge {
            fn write_clipboard(
                &self,
                payload: &ClipboardWritePayload,
                plain_only: bool,
            ) -> Result<crate::ports::ClipboardWriteReceipt, String> {
                self.writes
                    .lock()
                    .unwrap()
                    .push((payload.clone(), plain_only));
                Ok(crate::ports::ClipboardWriteReceipt {
                    operation_token: payload.operation_token.clone(),
                    sequence_number: None,
                })
            }

            fn paste_into_target(
                &self,
                _expected_target: Option<&TargetWindowContext>,
            ) -> PasteResult {
                PasteResult::Pasted
            }

            fn restore_target_focus(&self, _expected_target: Option<&TargetWindowContext>) -> bool {
                true
            }

            fn capture_target_context(&self) -> Option<TargetWindowContext> {
                None
            }

            fn current_displays(&self) -> Vec<snipark_domain::DisplayWorkArea> {
                Vec::new()
            }

            fn caret_or_cursor_anchor(
                &self,
            ) -> (Option<snipark_domain::Rect>, Option<snipark_domain::Point>) {
                (None, None)
            }

            fn apply_launch_at_login(&self, _enabled: bool) -> Result<(), String> {
                Ok(())
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let storage = Storage::open(dir.path()).unwrap();
        let bridge = Arc::new(RecordingBridge::default());
        let svc = ClipboardService::new(
            storage,
            Arc::new(MemorySecretStore::default()),
            bridge.clone(),
        )
        .unwrap();

        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([40, 120, 220, 255]));
        let mut png_bytes = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(
                &mut std::io::Cursor::new(&mut png_bytes),
                image::ImageFormat::Png,
            )
            .unwrap();

        let img_id = match svc
            .ingest(ClipboardSnapshot {
                representations: vec![Representation::image_bytes(png_bytes, 4, 4, "image/png")],
                captured_at: Utc::now(),
                source_app: None,
                source_method: SourceMethod::ClipboardOwner,
                source_confidence: SourceConfidence::Exact,
                is_sensitive: false,
                operation_token: None,
                sequence_number: None,
            })
            .unwrap()
        {
            IngestOutcome::Created(id) => id,
            other => panic!("expected image Created, got {other:?}"),
        };

        let file_id = match svc
            .ingest(ClipboardSnapshot {
                representations: vec![Representation::file_list(vec![FileRef {
                    path: "C:\\Temp\\demo.pdf".into(),
                    name: "demo.pdf".into(),
                }])],
                captured_at: Utc::now(),
                source_app: None,
                source_method: SourceMethod::ClipboardOwner,
                source_confidence: SourceConfidence::Exact,
                is_sensitive: false,
                operation_token: None,
                sequence_number: None,
            })
            .unwrap()
        {
            IngestOutcome::Created(id) => id,
            other => panic!("expected file Created, got {other:?}"),
        };

        let rich_target = TargetWindowContext {
            window_token: 1,
            process_id: 100,
            app_name: Some("WeChat".into()),
            focus_child_token: None,
            input_kind: TargetInputKind::RichOrUnknown,
        };
        let plain_target = TargetWindowContext {
            window_token: 2,
            process_id: 200,
            app_name: Some("WindowsTerminal".into()),
            focus_child_token: None,
            input_kind: TargetInputKind::PlainTextOnly,
        };
        let fm_target = TargetWindowContext {
            window_token: 3,
            process_id: 300,
            app_name: Some("explorer".into()),
            focus_child_token: None,
            input_kind: TargetInputKind::FileManager,
        };

        // 1. Image -> Rich target: native image_png, NO plain_text pollution
        svc.copy_or_paste_entry(&img_id, false, true, Some(&rich_target))
            .unwrap();
        // 2. Image -> PlainTextOnly target: automatic local .png disk path as plain_text!
        svc.copy_or_paste_entry(&img_id, false, true, Some(&plain_target))
            .unwrap();
        // 3. Image -> FileManager target: both file_paths (.png) and image_png!
        svc.copy_or_paste_entry(&img_id, false, true, Some(&fm_target))
            .unwrap();
        // 4. Image + Shift+Enter (plain_only) -> Rich target: local .png disk path!
        svc.copy_or_paste_entry(&img_id, true, true, Some(&rich_target))
            .unwrap();
        // 5. File -> Rich target: native file_paths (CF_HDROP)
        svc.copy_or_paste_entry(&file_id, false, true, Some(&rich_target))
            .unwrap();
        // 6. File -> PlainTextOnly target: automatic path text!
        svc.copy_or_paste_entry(&file_id, false, true, Some(&plain_target))
            .unwrap();

        let writes = bridge.writes.lock().unwrap();
        assert_eq!(writes.len(), 6);

        // 1. Rich image
        assert!(writes[0].0.image_png.is_some());
        assert!(writes[0].0.plain_text.is_none());
        assert!(writes[0].0.file_paths.is_none());
        assert!(!writes[0].1);

        // 2. PlainTextOnly image -> .png path
        assert!(writes[1].0.image_png.is_none());
        assert!(
            writes[1]
                .0
                .plain_text
                .as_deref()
                .is_some_and(|p| p.ends_with(".png"))
        );
        assert!(writes[1].1);

        // 3. FileManager image -> file_paths + image_png
        assert!(writes[2].0.image_png.is_some());
        assert!(
            writes[2]
                .0
                .file_paths
                .as_ref()
                .is_some_and(|v| v.len() == 1 && v[0].ends_with(".png"))
        );

        // 4. Shift+Enter image -> .png path
        assert!(writes[3].0.image_png.is_none());
        assert!(
            writes[3]
                .0
                .plain_text
                .as_deref()
                .is_some_and(|p| p.ends_with(".png"))
        );
        assert!(writes[3].1);

        // 5. Rich file -> file_paths
        assert_eq!(
            writes[4].0.file_paths.as_deref(),
            Some(&["C:\\Temp\\demo.pdf".to_string()][..])
        );
        assert!(writes[4].0.plain_text.is_none());

        // 6. PlainTextOnly file -> plain_text path
        assert_eq!(
            writes[5].0.plain_text.as_deref(),
            Some("C:\\Temp\\demo.pdf")
        );
        assert!(writes[5].0.file_paths.is_none());
    }

    #[test]
    fn clear_api_key_and_draft_connection_gates_work() {
        let (_dir, svc) = make_service();
        assert!(!svc.has_translation_api_key());

        svc.save_translation_api_key("  sk-demo-key  ").unwrap();
        assert!(svc.has_translation_api_key());

        svc.clear_translation_api_key().unwrap();
        assert!(!svc.has_translation_api_key());

        let offline_draft = TranslationSettings {
            offline_only: true,
            endpoint_url: "https://api.example.com/v1".into(),
            ..Default::default()
        };
        assert!(matches!(
            svc.test_translation_connection_draft(
                &offline_draft,
                Some("sk-draft"),
                ResolvedLocale::ZhCn
            ),
            Err(AppError::Translation(
                snipark_translation::TranslationError::OfflineModeBlocked
            ))
        ));

        let empty_draft = TranslationSettings {
            offline_only: false,
            endpoint_url: String::new(),
            ..Default::default()
        };
        assert!(matches!(
            svc.test_translation_connection_draft(&empty_draft, None, ResolvedLocale::EnUs),
            Err(AppError::Translation(
                snipark_translation::TranslationError::NotConfigured
            ))
        ));
    }
}
