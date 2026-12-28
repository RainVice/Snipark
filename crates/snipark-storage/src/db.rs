use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Duration, Utc};
use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, params};
use uuid::Uuid;

use snipark_domain::{
    AppSettings, Category, CategoryFilter, ContentKind, DomainError, Entry, EntryId, FileRef,
    ImageAttachment, KeybindingProfile, Occurrence, Representation, RepresentationPayload,
    RetentionLimits, SourceApp, SourceConfidence, SourceFilter, SourceMethod, SystemCategory,
};

use crate::attachments::AttachmentStore;
use crate::error::StorageError;

pub const CURRENT_SCHEMA_VERSION: &str = "1";

#[derive(Debug, Clone, Default)]
pub struct EntryQuery {
    pub category: CategoryFilter,
    pub source: SourceFilter,
    pub search_query: String,
    pub limit: usize,
    pub offset: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceFacet {
    pub app_key: String,
    pub display_name: String,
    pub icon_key: Option<String>,
    pub entry_count: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClearRange {
    LastHour,
    Today,
    AllUnprotected,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageStats {
    pub db_bytes: u64,
    pub attachments_bytes: u64,
    pub entry_count: u64,
    pub attachment_count: u64,
}

pub struct Storage {
    conn: Connection,
    db_path: PathBuf,
    attachments: AttachmentStore,
}

impl Storage {
    /// Opens or creates the Snipark database under `data_dir`.
    /// Strict safety rule (05-quality.md & D05): if an existing non-empty database file has an
    /// unrecognized or legacy schema version, or fails integrity check, open FAILS without
    /// modifying or overwriting a single byte of the existing file.
    pub fn open(data_dir: &Path) -> Result<Self, StorageError> {
        fs::create_dir_all(data_dir)?;
        let db_path = data_dir.join("snipark.db");
        let attachments_dir = data_dir.join("attachments");

        let existing_non_empty = db_path.metadata().map(|m| m.len() > 0).unwrap_or(false);

        if existing_non_empty {
            // Inspect read-only first so we never modify an unsupported or corrupt file.
            let ro_conn = Connection::open_with_flags(
                &db_path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .map_err(|e| StorageError::CorruptDatabase(e.to_string()))?;

            let integrity: String = ro_conn
                .query_row("PRAGMA quick_check", [], |row| row.get(0))
                .map_err(|e| StorageError::CorruptDatabase(e.to_string()))?;
            if integrity != "ok" {
                return Err(StorageError::CorruptDatabase(integrity));
            }

            let has_meta: bool = ro_conn
                .query_row(
                    "SELECT COUNT(*) > 0 FROM sqlite_master WHERE type = 'table' AND name = 'meta'",
                    [],
                    |row| row.get(0),
                )
                .map_err(|e| StorageError::CorruptDatabase(e.to_string()))?;
            if !has_meta {
                return Err(StorageError::CorruptDatabase(
                    "missing meta table (legacy or foreign database)".into(),
                ));
            }

            let version: Option<String> = ro_conn
                .query_row(
                    "SELECT value FROM meta WHERE key = 'schema_version'",
                    [],
                    |row| row.get(0),
                )
                .optional()?;

            match version {
                Some(ref v) if v == CURRENT_SCHEMA_VERSION => {}
                Some(v) => {
                    return Err(StorageError::UnsupportedFormatVersion {
                        found: v,
                        expected: CURRENT_SCHEMA_VERSION.to_string(),
                    });
                }
                None => {
                    return Err(StorageError::CorruptDatabase(
                        "meta table missing schema_version".into(),
                    ));
                }
            }
            drop(ro_conn);
        }

        let conn = Connection::open_with_flags(
            &db_path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(std::time::Duration::from_millis(500))?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA foreign_keys = ON;
             PRAGMA synchronous = NORMAL;
             PRAGMA cache_size = -256;
             PRAGMA mmap_size = 0;",
        )?;

        if !existing_non_empty {
            init_schema(&conn)?;
        }

        let attachments = AttachmentStore::new(attachments_dir)?;
        let storage = Self {
            conn,
            db_path,
            attachments,
        };
        let _ = storage.clean_orphan_attachments();
        Ok(storage)
    }

    pub fn attachments(&self) -> &AttachmentStore {
        &self.attachments
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    pub fn checkpoint_on_shutdown(&self) -> Result<(), StorageError> {
        self.conn
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
        Ok(())
    }

    /// Shrinks SQLite page cache and passively checkpoints WAL when the UI is idle.
    pub fn release_idle_memory(&self) -> Result<(), StorageError> {
        self.conn
            .execute_batch("PRAGMA shrink_memory; PRAGMA wal_checkpoint(PASSIVE);")?;
        Ok(())
    }

    /// Inserts a new entry or deduplicates against an existing entry matching `payload_hash`.
    /// Returns `(entry_id, was_deduplicated)`.
    #[allow(clippy::too_many_arguments)]
    pub fn store_captured_entry(
        &mut self,
        kind: ContentKind,
        payload_hash: &str,
        summary: &str,
        char_count: usize,
        line_count: usize,
        byte_size: u64,
        is_sensitive: bool,
        captured_at: DateTime<Utc>,
        representations: Vec<Representation>,
        source_app: Option<&SourceApp>,
        source_method: SourceMethod,
        source_confidence: SourceConfidence,
        deduplicate: bool,
    ) -> Result<(EntryId, bool), StorageError> {
        // Publish any raw ImageBytes atomically before opening the SQLite write transaction.
        let mut materialized_reps = Vec::with_capacity(representations.len());
        let mut published_attachments: Vec<ImageAttachment> = Vec::new();
        for rep in representations {
            match rep.payload {
                RepresentationPayload::ImageBytes {
                    bytes,
                    width,
                    height,
                    mime,
                } => {
                    let att = self
                        .attachments
                        .publish_image(&bytes, width, height, &mime)?;
                    published_attachments.push(att.clone());
                    materialized_reps.push(Representation::image_ref(att));
                }
                _ => materialized_reps.push(rep),
            }
        }

        let tx = self.conn.transaction()?;
        let captured_str = captured_at.to_rfc3339();

        let app_key_opt = if let Some(app) = source_app {
            tx.execute(
                "INSERT INTO applications (app_key, display_name, icon_key, last_seen_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(app_key) DO UPDATE SET
                    display_name = excluded.display_name,
                    icon_key = COALESCE(excluded.icon_key, applications.icon_key),
                    last_seen_at = excluded.last_seen_at",
                params![app.app_key, app.display_name, app.icon_key, captured_str],
            )?;
            Some(app.app_key.as_str())
        } else {
            None
        };

        if deduplicate {
            let existing_id: Option<String> = tx
                .query_row(
                    "SELECT id FROM entries WHERE payload_hash = ?1 ORDER BY last_copied_at DESC LIMIT 1",
                    params![payload_hash],
                    |row| row.get(0),
                )
                .optional()?;

            if let Some(id_str) = existing_id {
                tx.execute(
                    "UPDATE entries
                     SET last_copied_at = ?1,
                         is_sensitive = CASE WHEN ?2 = 1 THEN 1 ELSE is_sensitive END
                     WHERE id = ?3",
                    params![captured_str, i32::from(is_sensitive), id_str],
                )?;

                let occ_id = Uuid::now_v7().to_string();
                tx.execute(
                    "INSERT INTO occurrences (id, entry_id, app_key, method, confidence, captured_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        occ_id,
                        id_str,
                        app_key_opt,
                        source_method.as_str(),
                        source_confidence.as_str(),
                        captured_str
                    ],
                )?;

                tx.commit()?;
                return Ok((EntryId(id_str), true));
            }
        }

        for att in &published_attachments {
            tx.execute(
                "INSERT OR IGNORE INTO attachments (id, rel_path, sha256, byte_size, width, height, mime, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    att.attachment_id,
                    att.rel_path,
                    att.sha256,
                    att.byte_size as i64,
                    att.width as i64,
                    att.height as i64,
                    att.mime,
                    captured_str
                ],
            )?;
        }

        let entry_id = EntryId::new();
        tx.execute(
            "INSERT INTO entries (
                id, kind, content_version, payload_hash, summary, char_count, line_count,
                byte_size, pinned, favorited, locked, is_sensitive, created_at, last_copied_at
             ) VALUES (?1, ?2, 1, ?3, ?4, ?5, ?6, ?7, 0, 0, 0, ?8, ?9, ?9)",
            params![
                entry_id.as_str(),
                kind.as_str(),
                payload_hash,
                summary,
                char_count as i64,
                line_count as i64,
                byte_size as i64,
                i32::from(is_sensitive),
                captured_str,
            ],
        )?;

        let mut searchable_parts = Vec::new();
        for rep in &materialized_reps {
            match &rep.payload {
                RepresentationPayload::PlainText { text } => {
                    searchable_parts.push(text.clone());
                    tx.execute(
                        "INSERT INTO representations (entry_id, format, kind, text_body, attachment_id, file_list_json)
                         VALUES (?1, ?2, 'plain_text', ?3, NULL, NULL)",
                        params![entry_id.as_str(), rep.format, text],
                    )?;
                }
                RepresentationPayload::Html { html } => {
                    tx.execute(
                        "INSERT INTO representations (entry_id, format, kind, text_body, attachment_id, file_list_json)
                         VALUES (?1, ?2, 'html', ?3, NULL, NULL)",
                        params![entry_id.as_str(), rep.format, html],
                    )?;
                }
                RepresentationPayload::Rtf { rtf } => {
                    tx.execute(
                        "INSERT INTO representations (entry_id, format, kind, text_body, attachment_id, file_list_json)
                         VALUES (?1, ?2, 'rtf', ?3, NULL, NULL)",
                        params![entry_id.as_str(), rep.format, rtf],
                    )?;
                }
                RepresentationPayload::ImageRef(att) => {
                    searchable_parts.push(format!("image {}x{}", att.width, att.height));
                    tx.execute(
                        "INSERT INTO representations (entry_id, format, kind, text_body, attachment_id, file_list_json)
                         VALUES (?1, ?2, 'image', NULL, ?3, NULL)",
                        params![entry_id.as_str(), rep.format, att.attachment_id],
                    )?;
                }
                RepresentationPayload::FileList { files } => {
                    for f in files {
                        searchable_parts.push(f.name.clone());
                        searchable_parts.push(f.path.clone());
                    }
                    let json = serde_json::to_string(files)?;
                    tx.execute(
                        "INSERT INTO representations (entry_id, format, kind, text_body, attachment_id, file_list_json)
                         VALUES (?1, ?2, 'file_list', NULL, NULL, ?3)",
                        params![entry_id.as_str(), rep.format, json],
                    )?;
                }
                RepresentationPayload::ImageBytes { .. } => {}
            }
        }

        let occ_id = Uuid::now_v7().to_string();
        tx.execute(
            "INSERT INTO occurrences (id, entry_id, app_key, method, confidence, captured_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                occ_id,
                entry_id.as_str(),
                app_key_opt,
                source_method.as_str(),
                source_confidence.as_str(),
                captured_str,
            ],
        )?;

        let searchable_text = searchable_parts.join("\n");
        update_search_index(&tx, entry_id.as_str(), &searchable_text)?;

        tx.commit()?;
        Ok((entry_id, false))
    }

    pub fn get_entry(&self, id: &EntryId) -> Result<Option<Entry>, StorageError> {
        let row_opt = self
            .conn
            .query_row(
                "SELECT id, kind, content_version, payload_hash, summary, char_count, line_count,
                        byte_size, pinned, favorited, locked, is_sensitive, created_at, last_copied_at
                 FROM entries WHERE id = ?1",
                params![id.as_str()],
                row_to_entry_shell,
            )
            .optional()?;

        let Some(mut entry) = row_opt else {
            return Ok(None);
        };
        self.hydrate_entries(std::slice::from_mut(&mut entry))?;
        Ok(Some(entry))
    }

    pub fn query_entries(&self, query: &EntryQuery) -> Result<Vec<Entry>, StorageError> {
        let mut sql = String::from(
            "SELECT e.id, e.kind, e.content_version, e.payload_hash, e.summary, e.char_count,
                    e.line_count, e.byte_size, e.pinned, e.favorited, e.locked, e.is_sensitive,
                    e.created_at, e.last_copied_at
             FROM entries e
             LEFT JOIN search_index si ON si.entry_id = e.id
             WHERE 1=1",
        );
        let mut args: Vec<rusqlite::types::Value> = Vec::new();

        match &query.category {
            CategoryFilter::System(SystemCategory::All) => {}
            CategoryFilter::System(SystemCategory::Favorites) => {
                sql.push_str(" AND e.favorited = 1");
            }
            CategoryFilter::System(SystemCategory::Text) => {
                sql.push_str(" AND e.kind = 'text'");
            }
            CategoryFilter::System(SystemCategory::Image) => {
                sql.push_str(" AND e.kind = 'image'");
            }
            CategoryFilter::System(SystemCategory::Link) => {
                sql.push_str(" AND e.kind = 'link'");
            }
            CategoryFilter::System(SystemCategory::File) => {
                sql.push_str(" AND e.kind = 'file'");
            }
            CategoryFilter::System(SystemCategory::Code) => {
                sql.push_str(" AND e.kind = 'code'");
            }
            CategoryFilter::Custom(cat_id) => {
                sql.push_str(
                    " AND EXISTS (SELECT 1 FROM category_memberships cm WHERE cm.entry_id = e.id AND cm.category_id = ?)",
                );
                args.push(rusqlite::types::Value::Text(cat_id.clone()));
            }
        }

        match &query.source {
            SourceFilter::All => {}
            SourceFilter::Unknown => {
                sql.push_str(
                    " AND EXISTS (SELECT 1 FROM occurrences o WHERE o.entry_id = e.id AND (o.app_key IS NULL OR o.confidence = 'unknown'))",
                );
            }
            SourceFilter::Apps(keys) if !keys.is_empty() => {
                let placeholders = vec!["?"; keys.len()].join(", ");
                sql.push_str(&format!(
                    " AND EXISTS (SELECT 1 FROM occurrences o WHERE o.entry_id = e.id AND o.app_key IN ({placeholders}))"
                ));
                for k in keys {
                    args.push(rusqlite::types::Value::Text(k.clone()));
                }
            }
            SourceFilter::Apps(_) => {}
        }

        // Whitespace-separated multi-term intersection supporting 1-char & 2-char CJK + symbols
        // + English case-insensitive substring matching (04-architecture.md).
        for term in query.search_query.split_whitespace() {
            let lowered = term.to_lowercase();
            sql.push_str(" AND (INSTR(LOWER(COALESCE(si.searchable_text, '')), ?) > 0 OR INSTR(LOWER(e.summary), ?) > 0)");
            args.push(rusqlite::types::Value::Text(lowered.clone()));
            args.push(rusqlite::types::Value::Text(lowered));
        }

        sql.push_str(" ORDER BY e.pinned DESC, e.last_copied_at DESC, e.id DESC");
        let limit = if query.limit == 0 { 500 } else { query.limit };
        sql.push_str(" LIMIT ? OFFSET ?");
        args.push(rusqlite::types::Value::Integer(limit as i64));
        args.push(rusqlite::types::Value::Integer(query.offset as i64));

        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows = stmt.query(rusqlite::params_from_iter(args))?;
        let mut entries = Vec::new();
        while let Some(row) = rows.next()? {
            entries.push(row_to_entry_shell(row)?);
        }
        drop(rows);
        drop(stmt);

        self.hydrate_entries(&mut entries)?;

        Ok(entries)
    }

    fn hydrate_entries(&self, entries: &mut [Entry]) -> Result<(), StorageError> {
        if entries.is_empty() {
            return Ok(());
        }
        const CHUNK_SIZE: usize = 400;

        for chunk in entries.chunks_mut(CHUNK_SIZE) {
            let mut idx_by_id = std::collections::HashMap::with_capacity(chunk.len());
            for (idx, entry) in chunk.iter().enumerate() {
                idx_by_id.insert(entry.id.as_str().to_owned(), idx);
            }
            let placeholders = vec!["?"; chunk.len()].join(", ");
            let id_params: Vec<rusqlite::types::Value> = chunk
                .iter()
                .map(|e| rusqlite::types::Value::Text(e.id.as_str().to_owned()))
                .collect();

            let rep_sql = format!(
                "SELECT r.entry_id, r.format, r.kind, r.text_body, r.file_list_json,
                        a.id, a.rel_path, a.sha256, a.byte_size, a.width, a.height, a.mime
                 FROM representations r
                 LEFT JOIN attachments a ON a.id = r.attachment_id
                 WHERE r.entry_id IN ({placeholders})
                 ORDER BY r.id ASC"
            );
            let mut rep_stmt = self.conn.prepare(&rep_sql)?;
            let rep_rows =
                rep_stmt.query_map(rusqlite::params_from_iter(id_params.iter()), |row| {
                    let entry_id: String = row.get(0)?;
                    let format: String = row.get(1)?;
                    let kind: String = row.get(2)?;
                    let text_body: Option<String> = row.get(3)?;
                    let file_list_json: Option<String> = row.get(4)?;
                    let att_id: Option<String> = row.get(5)?;
                    let rel_path: Option<String> = row.get(6)?;
                    let sha256: Option<String> = row.get(7)?;
                    let byte_size: Option<i64> = row.get(8)?;
                    let width: Option<i64> = row.get(9)?;
                    let height: Option<i64> = row.get(10)?;
                    let mime: Option<String> = row.get(11)?;
                    Ok((
                        entry_id,
                        format,
                        kind,
                        text_body,
                        file_list_json,
                        att_id,
                        rel_path,
                        sha256,
                        byte_size,
                        width,
                        height,
                        mime,
                    ))
                })?;
            for row in rep_rows {
                let (
                    entry_id,
                    format,
                    kind,
                    text_body,
                    file_list_json,
                    att_id,
                    rel_path,
                    sha256,
                    byte_size,
                    width,
                    height,
                    mime,
                ) = row?;
                let Some(&idx) = idx_by_id.get(&entry_id) else {
                    continue;
                };
                let payload = match kind.as_str() {
                    "plain_text" => RepresentationPayload::PlainText {
                        text: text_body.unwrap_or_default(),
                    },
                    "html" => RepresentationPayload::Html {
                        html: text_body.unwrap_or_default(),
                    },
                    "rtf" => RepresentationPayload::Rtf {
                        rtf: text_body.unwrap_or_default(),
                    },
                    "image" => {
                        if let (Some(attachment_id), Some(rel_path), Some(sha256)) =
                            (att_id, rel_path, sha256)
                        {
                            RepresentationPayload::ImageRef(ImageAttachment {
                                attachment_id,
                                rel_path,
                                sha256,
                                byte_size: byte_size.unwrap_or(0).max(0) as u64,
                                width: width.unwrap_or(0).max(0) as u32,
                                height: height.unwrap_or(0).max(0) as u32,
                                mime: mime.unwrap_or_else(|| "image/png".into()),
                            })
                        } else {
                            continue;
                        }
                    }
                    "file_list" => {
                        let files: Vec<FileRef> = file_list_json
                            .as_deref()
                            .and_then(|j| serde_json::from_str(j).ok())
                            .unwrap_or_default();
                        RepresentationPayload::FileList { files }
                    }
                    _ => continue,
                };
                chunk[idx]
                    .representations
                    .push(Representation { format, payload });
            }

            let occ_sql = format!(
                "SELECT o.entry_id, o.id, o.method, o.confidence, o.captured_at,
                        a.app_key, a.display_name, a.icon_key
                 FROM occurrences o
                 LEFT JOIN applications a ON a.app_key = o.app_key
                 WHERE o.entry_id IN ({placeholders})
                 ORDER BY o.captured_at DESC"
            );
            let mut occ_stmt = self.conn.prepare(&occ_sql)?;
            let occ_rows =
                occ_stmt.query_map(rusqlite::params_from_iter(id_params.iter()), |row| {
                    let entry_id: String = row.get(0)?;
                    let id: String = row.get(1)?;
                    let method: String = row.get(2)?;
                    let confidence: String = row.get(3)?;
                    let captured_at: String = row.get(4)?;
                    let app_key: Option<String> = row.get(5)?;
                    let display_name: Option<String> = row.get(6)?;
                    let icon_key: Option<String> = row.get(7)?;
                    Ok((
                        entry_id,
                        id,
                        method,
                        confidence,
                        captured_at,
                        app_key,
                        display_name,
                        icon_key,
                    ))
                })?;
            for row in occ_rows {
                let (
                    entry_id,
                    id,
                    method,
                    confidence,
                    captured_at,
                    app_key,
                    display_name,
                    icon_key,
                ) = row?;
                let Some(&idx) = idx_by_id.get(&entry_id) else {
                    continue;
                };
                let app = match (app_key, display_name) {
                    (Some(k), Some(name)) => Some(SourceApp {
                        app_key: k,
                        display_name: name,
                        icon_key,
                    }),
                    _ => None,
                };
                let parsed_time = DateTime::parse_from_rfc3339(&captured_at)
                    .map(|dt| dt.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now());
                let eid = chunk[idx].id.clone();
                chunk[idx].occurrences.push(Occurrence {
                    id,
                    entry_id: eid,
                    app,
                    method: SourceMethod::parse_str(&method),
                    confidence: SourceConfidence::parse_str(&confidence),
                    captured_at: parsed_time,
                });
            }

            let cat_sql = format!(
                "SELECT entry_id, category_id FROM category_memberships
                 WHERE entry_id IN ({placeholders})
                 ORDER BY category_id ASC"
            );
            let mut cat_stmt = self.conn.prepare(&cat_sql)?;
            let cat_rows = cat_stmt
                .query_map(rusqlite::params_from_iter(id_params.iter()), |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?;
            for row in cat_rows {
                let (entry_id, cid) = row?;
                if let Some(&idx) = idx_by_id.get(&entry_id) {
                    chunk[idx].category_ids.push(cid);
                }
            }
        }

        Ok(())
    }

    pub fn list_source_facets(&self) -> Result<Vec<SourceFacet>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT a.app_key, a.display_name, a.icon_key, COUNT(DISTINCT o.entry_id) AS cnt
             FROM applications a
             JOIN occurrences o ON o.app_key = a.app_key
             GROUP BY a.app_key
             ORDER BY MAX(o.captured_at) DESC, cnt DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(SourceFacet {
                app_key: row.get(0)?,
                display_name: row.get(1)?,
                icon_key: row.get(2)?,
                entry_count: row.get::<_, i64>(3)?.max(0) as u64,
            })
        })?;
        let mut result = Vec::new();
        for row in rows {
            result.push(row?);
        }
        Ok(result)
    }

    pub fn set_pin(&mut self, id: &EntryId, pinned: bool) -> Result<(), StorageError> {
        self.conn.execute(
            "UPDATE entries SET pinned = ?1 WHERE id = ?2",
            params![i32::from(pinned), id.as_str()],
        )?;
        Ok(())
    }

    pub fn set_favorite(&mut self, id: &EntryId, favorited: bool) -> Result<(), StorageError> {
        self.conn.execute(
            "UPDATE entries SET favorited = ?1 WHERE id = ?2",
            params![i32::from(favorited), id.as_str()],
        )?;
        Ok(())
    }

    pub fn set_lock(&mut self, id: &EntryId, locked: bool) -> Result<(), StorageError> {
        self.conn.execute(
            "UPDATE entries SET locked = ?1 WHERE id = ?2",
            params![i32::from(locked), id.as_str()],
        )?;
        Ok(())
    }

    pub fn reclassify_entry(
        &mut self,
        id: &EntryId,
        kind: ContentKind,
    ) -> Result<(), StorageError> {
        self.conn.execute(
            "UPDATE entries SET kind = ?1, content_version = content_version + 1 WHERE id = ?2",
            params![kind.as_str(), id.as_str()],
        )?;
        Ok(())
    }

    /// Deletes an entry unless it is locked. Returns the deleted `Entry` snapshot so callers
    /// can offer short-term undo (not used for privacy immediate purge).
    pub fn delete_entry(
        &mut self,
        id: &EntryId,
        force_ignore_lock: bool,
    ) -> Result<Entry, StorageError> {
        let Some(entry) = self.get_entry(id)? else {
            return Err(StorageError::NotFound(id.0.clone()));
        };
        if entry.locked && !force_ignore_lock {
            return Err(StorageError::EntryLocked(id.0.clone()));
        }

        let tx = self.conn.transaction()?;
        tx.execute(
            "DELETE FROM search_fts WHERE entry_id = ?1",
            params![id.as_str()],
        )?;
        tx.execute("DELETE FROM entries WHERE id = ?1", params![id.as_str()])?;
        let unreferenced = sweep_unreferenced_attachment_rows(&tx)?;
        tx.commit()?;

        for rel in unreferenced {
            let _ = self.attachments.remove_file(&rel);
        }
        Ok(entry)
    }

    /// Restores a previously deleted entry (used for short-term Undo).
    pub fn restore_entry(&mut self, entry: &Entry) -> Result<(), StorageError> {
        let tx = self.conn.transaction()?;
        let created = entry.created_at.to_rfc3339();
        let copied = entry.last_copied_at.to_rfc3339();

        tx.execute(
            "INSERT OR REPLACE INTO entries (
                id, kind, content_version, payload_hash, summary, char_count, line_count,
                byte_size, pinned, favorited, locked, is_sensitive, created_at, last_copied_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                entry.id.as_str(),
                entry.kind.as_str(),
                entry.content_version as i64,
                entry.payload_hash,
                entry.summary,
                entry.char_count as i64,
                entry.line_count as i64,
                entry.byte_size as i64,
                i32::from(entry.pinned),
                i32::from(entry.favorited),
                i32::from(entry.locked),
                i32::from(entry.is_sensitive),
                created,
                copied,
            ],
        )?;

        let mut searchable_parts = Vec::new();
        for rep in &entry.representations {
            match &rep.payload {
                RepresentationPayload::PlainText { text } => {
                    searchable_parts.push(text.clone());
                    tx.execute(
                        "INSERT INTO representations (entry_id, format, kind, text_body, attachment_id, file_list_json)
                         VALUES (?1, ?2, 'plain_text', ?3, NULL, NULL)",
                        params![entry.id.as_str(), rep.format, text],
                    )?;
                }
                RepresentationPayload::Html { html } => {
                    tx.execute(
                        "INSERT INTO representations (entry_id, format, kind, text_body, attachment_id, file_list_json)
                         VALUES (?1, ?2, 'html', ?3, NULL, NULL)",
                        params![entry.id.as_str(), rep.format, html],
                    )?;
                }
                RepresentationPayload::Rtf { rtf } => {
                    tx.execute(
                        "INSERT INTO representations (entry_id, format, kind, text_body, attachment_id, file_list_json)
                         VALUES (?1, ?2, 'rtf', ?3, NULL, NULL)",
                        params![entry.id.as_str(), rep.format, rtf],
                    )?;
                }
                RepresentationPayload::ImageRef(att) => {
                    tx.execute(
                        "INSERT OR IGNORE INTO attachments (id, rel_path, sha256, byte_size, width, height, mime, created_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                        params![
                            att.attachment_id,
                            att.rel_path,
                            att.sha256,
                            att.byte_size as i64,
                            att.width as i64,
                            att.height as i64,
                            att.mime,
                            created
                        ],
                    )?;
                    tx.execute(
                        "INSERT INTO representations (entry_id, format, kind, text_body, attachment_id, file_list_json)
                         VALUES (?1, ?2, 'image', NULL, ?3, NULL)",
                        params![entry.id.as_str(), rep.format, att.attachment_id],
                    )?;
                }
                RepresentationPayload::FileList { files } => {
                    for f in files {
                        searchable_parts.push(f.name.clone());
                        searchable_parts.push(f.path.clone());
                    }
                    let json = serde_json::to_string(files)?;
                    tx.execute(
                        "INSERT INTO representations (entry_id, format, kind, text_body, attachment_id, file_list_json)
                         VALUES (?1, ?2, 'file_list', NULL, NULL, ?3)",
                        params![entry.id.as_str(), rep.format, json],
                    )?;
                }
                RepresentationPayload::ImageBytes { .. } => {}
            }
        }

        for occ in &entry.occurrences {
            let app_key = if let Some(app) = &occ.app {
                tx.execute(
                    "INSERT OR IGNORE INTO applications (app_key, display_name, icon_key, last_seen_at)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![app.app_key, app.display_name, app.icon_key, occ.captured_at.to_rfc3339()],
                )?;
                Some(app.app_key.as_str())
            } else {
                None
            };
            tx.execute(
                "INSERT OR IGNORE INTO occurrences (id, entry_id, app_key, method, confidence, captured_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    occ.id,
                    entry.id.as_str(),
                    app_key,
                    occ.method.as_str(),
                    occ.confidence.as_str(),
                    occ.captured_at.to_rfc3339(),
                ],
            )?;
        }

        for cid in &entry.category_ids {
            tx.execute(
                "INSERT OR IGNORE INTO category_memberships (category_id, entry_id) VALUES (?1, ?2)",
                params![cid, entry.id.as_str()],
            )?;
        }

        update_search_index(&tx, entry.id.as_str(), &searchable_parts.join("\n"))?;
        tx.commit()?;
        Ok(())
    }

    // ---- Custom Categories ----

    pub fn list_custom_categories(&self) -> Result<Vec<Category>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, color_hex, icon_name, sort_order, hidden, is_system
             FROM categories WHERE is_system = 0 ORDER BY sort_order ASC, name ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(Category {
                id: row.get(0)?,
                name: row.get(1)?,
                color_hex: row.get(2)?,
                icon_name: row.get(3)?,
                sort_order: row.get(4)?,
                hidden: row.get::<_, i32>(5)? != 0,
                is_system: row.get::<_, i32>(6)? != 0,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn create_custom_category(
        &mut self,
        name: &str,
        color_hex: &str,
        icon_name: &str,
    ) -> Result<Category, StorageError> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(DomainError::EmptyCategoryName.into());
        }
        let exists: bool = self.conn.query_row(
            "SELECT COUNT(*) > 0 FROM categories WHERE LOWER(name) = LOWER(?1)",
            params![trimmed],
            |row| row.get(0),
        )?;
        if exists {
            return Err(DomainError::DuplicateCategoryName(trimmed.to_string()).into());
        }

        let max_order: i32 = self.conn.query_row(
            "SELECT COALESCE(MAX(sort_order), 0) FROM categories",
            [],
            |row| row.get(0),
        )?;
        let id = format!("cat_{}", Uuid::now_v7());
        let sort_order = max_order + 10;
        self.conn.execute(
            "INSERT INTO categories (id, name, color_hex, icon_name, sort_order, hidden, is_system)
             VALUES (?1, ?2, ?3, ?4, ?5, 0, 0)",
            params![id, trimmed, color_hex, icon_name, sort_order],
        )?;

        Ok(Category {
            id,
            name: trimmed.to_string(),
            color_hex: color_hex.to_string(),
            icon_name: icon_name.to_string(),
            sort_order,
            hidden: false,
            is_system: false,
        })
    }

    pub fn rename_custom_category(&mut self, id: &str, new_name: &str) -> Result<(), StorageError> {
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            return Err(DomainError::EmptyCategoryName.into());
        }
        if SystemCategory::from_id(id).is_some() {
            return Err(DomainError::ProtectedSystemCategory.into());
        }
        let exists: bool = self.conn.query_row(
            "SELECT COUNT(*) > 0 FROM categories WHERE LOWER(name) = LOWER(?1) AND id != ?2",
            params![trimmed, id],
            |row| row.get(0),
        )?;
        if exists {
            return Err(DomainError::DuplicateCategoryName(trimmed.to_string()).into());
        }
        self.conn.execute(
            "UPDATE categories SET name = ?1 WHERE id = ?2",
            params![trimmed, id],
        )?;
        Ok(())
    }

    /// Deleting a category cascades ONLY `category_memberships`; entries stay untouched!
    pub fn delete_custom_category(&mut self, id: &str) -> Result<(), StorageError> {
        if SystemCategory::from_id(id).is_some() {
            return Err(DomainError::ProtectedSystemCategory.into());
        }
        self.conn.execute(
            "DELETE FROM categories WHERE id = ?1 AND is_system = 0",
            params![id],
        )?;
        Ok(())
    }

    pub fn reorder_custom_categories(
        &mut self,
        ordered_ids: &[String],
    ) -> Result<(), StorageError> {
        let tx = self.conn.transaction()?;
        for (idx, id) in ordered_ids.iter().enumerate() {
            tx.execute(
                "UPDATE categories SET sort_order = ?1 WHERE id = ?2 AND is_system = 0",
                params![((idx as i32) + 1) * 10, id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn add_entry_to_category(
        &mut self,
        entry_id: &EntryId,
        category_id: &str,
    ) -> Result<(), StorageError> {
        self.conn.execute(
            "INSERT OR IGNORE INTO category_memberships (category_id, entry_id) VALUES (?1, ?2)",
            params![category_id, entry_id.as_str()],
        )?;
        Ok(())
    }

    pub fn remove_entry_from_category(
        &mut self,
        entry_id: &EntryId,
        category_id: &str,
    ) -> Result<(), StorageError> {
        self.conn.execute(
            "DELETE FROM category_memberships WHERE category_id = ?1 AND entry_id = ?2",
            params![category_id, entry_id.as_str()],
        )?;
        Ok(())
    }

    // ---- Retention & Clearing ----

    fn compute_retention_prune_ids(
        &self,
        limits: &RetentionLimits,
        now: DateTime<Utc>,
    ) -> Result<Vec<String>, StorageError> {
        // Unprotected entries only: not pinned, not favorited, not locked, no manual category.
        let mut stmt = self.conn.prepare(
            "SELECT e.id, e.last_copied_at, e.byte_size
             FROM entries e
             WHERE e.pinned = 0 AND e.favorited = 0 AND e.locked = 0
               AND NOT EXISTS (SELECT 1 FROM category_memberships cm WHERE cm.entry_id = e.id)
             ORDER BY e.last_copied_at DESC, e.id DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?.max(0) as u64,
            ))
        })?;

        let cutoff = limits
            .retention_days
            .map(|days| now - Duration::days(i64::from(days)));

        let mut kept_count = 0u32;
        let mut kept_bytes = 0u64;
        let mut to_delete = Vec::new();

        for row in rows {
            let (id, copied_str, bytes) = row?;
            let copied_at = DateTime::parse_from_rfc3339(&copied_str)
                .map(|d| d.with_timezone(&Utc))
                .unwrap_or(now);

            let expired = cutoff.is_some_and(|c| copied_at < c);
            let over_count = limits.max_entries.is_some_and(|max_c| kept_count >= max_c);
            let over_bytes = limits
                .max_total_bytes
                .is_some_and(|max_b| kept_bytes.saturating_add(bytes) > max_b);

            if expired || over_count || over_bytes {
                to_delete.push(id);
            } else {
                kept_count += 1;
                kept_bytes = kept_bytes.saturating_add(bytes);
            }
        }
        Ok(to_delete)
    }

    pub fn preview_retention_prune(
        &self,
        limits: &RetentionLimits,
        now: DateTime<Utc>,
    ) -> Result<usize, StorageError> {
        Ok(self.compute_retention_prune_ids(limits, now)?.len())
    }

    pub fn apply_retention_limits(
        &mut self,
        limits: &RetentionLimits,
        now: DateTime<Utc>,
    ) -> Result<usize, StorageError> {
        let ids = self.compute_retention_prune_ids(limits, now)?;
        if ids.is_empty() {
            return Ok(0);
        }
        self.delete_entry_ids_batch(&ids)
    }

    fn compute_clear_range_ids(
        &self,
        range: ClearRange,
        now: DateTime<Utc>,
    ) -> Result<Vec<String>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT e.id, e.last_copied_at
             FROM entries e
             WHERE e.pinned = 0 AND e.favorited = 0 AND e.locked = 0
               AND NOT EXISTS (SELECT 1 FROM category_memberships cm WHERE cm.entry_id = e.id)",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;

        let threshold = match range {
            ClearRange::LastHour => Some(now - Duration::hours(1)),
            ClearRange::Today => now
                .date_naive()
                .and_hms_opt(0, 0, 0)
                .map(|dt| DateTime::<Utc>::from_naive_utc_and_offset(dt, Utc)),
            ClearRange::AllUnprotected => None,
        };

        let mut ids = Vec::new();
        for row in rows {
            let (id, copied_str) = row?;
            let copied = DateTime::parse_from_rfc3339(&copied_str)
                .map(|d| d.with_timezone(&Utc))
                .unwrap_or(now);
            let matches = match threshold {
                Some(t) => copied >= t,
                None => true,
            };
            if matches {
                ids.push(id);
            }
        }
        Ok(ids)
    }

    pub fn preview_clear_range(
        &self,
        range: ClearRange,
        now: DateTime<Utc>,
    ) -> Result<usize, StorageError> {
        Ok(self.compute_clear_range_ids(range, now)?.len())
    }

    pub fn clear_range(
        &mut self,
        range: ClearRange,
        now: DateTime<Utc>,
    ) -> Result<usize, StorageError> {
        let ids = self.compute_clear_range_ids(range, now)?;
        if ids.is_empty() {
            return Ok(0);
        }
        self.delete_entry_ids_batch(&ids)
    }

    fn delete_entry_ids_batch(&mut self, ids: &[String]) -> Result<usize, StorageError> {
        let tx = self.conn.transaction()?;
        for id in ids {
            tx.execute("DELETE FROM search_fts WHERE entry_id = ?1", params![id])?;
            tx.execute("DELETE FROM entries WHERE id = ?1", params![id])?;
        }
        let unreferenced = sweep_unreferenced_attachment_rows(&tx)?;
        tx.commit()?;

        for rel in unreferenced {
            let _ = self.attachments.remove_file(&rel);
        }
        Ok(ids.len())
    }

    // ---- Settings & Keybindings ----

    pub fn load_settings(&self) -> Result<AppSettings, StorageError> {
        let raw: Option<String> = self
            .conn
            .query_row(
                "SELECT value_json FROM settings WHERE key = 'app_settings'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        match raw {
            Some(json) => Ok(serde_json::from_str(&json)?),
            None => Ok(AppSettings::default()),
        }
    }

    pub fn save_settings(&mut self, settings: &AppSettings) -> Result<(), StorageError> {
        let json = serde_json::to_string(settings)?;
        self.conn.execute(
            "INSERT INTO settings (key, value_json) VALUES ('app_settings', ?1)
             ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json",
            params![json],
        )?;
        Ok(())
    }

    pub fn load_keybindings(&self, platform: &str) -> Result<KeybindingProfile, StorageError> {
        let raw: Option<String> = self
            .conn
            .query_row(
                "SELECT profile_json FROM key_bindings WHERE platform = ?1",
                params![platform],
                |row| row.get(0),
            )
            .optional()?;
        match raw {
            Some(json) => {
                let profile: KeybindingProfile = serde_json::from_str(&json)?;
                profile.validate(platform)?;
                Ok(profile)
            }
            None => Ok(KeybindingProfile::default_for_platform(platform)),
        }
    }

    pub fn save_keybindings(&mut self, profile: &KeybindingProfile) -> Result<(), StorageError> {
        profile.validate(&profile.platform)?;
        let json = serde_json::to_string(profile)?;
        self.conn.execute(
            "INSERT INTO key_bindings (platform, profile_json) VALUES (?1, ?2)
             ON CONFLICT(platform) DO UPDATE SET profile_json = excluded.profile_json",
            params![profile.platform, json],
        )?;
        Ok(())
    }

    // ---- Storage Stats & Maintenance ----

    pub fn storage_stats(&self) -> Result<StorageStats, StorageError> {
        let db_bytes = fs::metadata(&self.db_path).map(|m| m.len()).unwrap_or(0);
        let attachments_bytes = self.attachments.total_bytes()?;
        let entry_count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM entries", [], |row| row.get(0))?;
        let attachment_count: i64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM attachments", [], |row| row.get(0))?;
        Ok(StorageStats {
            db_bytes,
            attachments_bytes,
            entry_count: entry_count.max(0) as u64,
            attachment_count: attachment_count.max(0) as u64,
        })
    }

    pub fn clean_orphan_attachments(&self) -> Result<u64, StorageError> {
        let mut stmt = self.conn.prepare("SELECT rel_path FROM attachments")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut referenced = HashSet::new();
        for r in rows {
            referenced.insert(r?);
        }
        self.attachments.clean_orphans(&referenced)
    }

    pub fn vacuum_and_clean(&mut self) -> Result<u64, StorageError> {
        let tx = self.conn.transaction()?;
        let unref = sweep_unreferenced_attachment_rows(&tx)?;
        tx.commit()?;
        for rel in unref {
            let _ = self.attachments.remove_file(&rel);
        }
        let cleaned = self.clean_orphan_attachments()?;
        self.conn.execute_batch("VACUUM;")?;
        Ok(cleaned)
    }
}

fn init_schema(conn: &Connection) -> Result<(), StorageError> {
    conn.execute_batch(
        "CREATE TABLE meta (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );
        INSERT INTO meta (key, value) VALUES ('schema_version', '1');
        INSERT INTO meta (key, value) VALUES ('app_name', 'Snipark');

        CREATE TABLE entries (
            id TEXT PRIMARY KEY,
            kind TEXT NOT NULL,
            content_version INTEGER NOT NULL DEFAULT 1,
            payload_hash TEXT NOT NULL,
            summary TEXT NOT NULL,
            char_count INTEGER NOT NULL DEFAULT 0,
            line_count INTEGER NOT NULL DEFAULT 0,
            byte_size INTEGER NOT NULL DEFAULT 0,
            pinned INTEGER NOT NULL DEFAULT 0,
            favorited INTEGER NOT NULL DEFAULT 0,
            locked INTEGER NOT NULL DEFAULT 0,
            is_sensitive INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL,
            last_copied_at TEXT NOT NULL
        );
        CREATE INDEX idx_entries_order ON entries(pinned DESC, last_copied_at DESC, id DESC);
        CREATE INDEX idx_entries_hash ON entries(payload_hash);
        CREATE INDEX idx_entries_kind ON entries(kind);

        CREATE TABLE attachments (
            id TEXT PRIMARY KEY,
            rel_path TEXT NOT NULL UNIQUE,
            sha256 TEXT NOT NULL,
            byte_size INTEGER NOT NULL,
            width INTEGER NOT NULL,
            height INTEGER NOT NULL,
            mime TEXT NOT NULL,
            created_at TEXT NOT NULL
        );

        CREATE TABLE representations (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            entry_id TEXT NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
            format TEXT NOT NULL,
            kind TEXT NOT NULL,
            text_body TEXT,
            attachment_id TEXT REFERENCES attachments(id),
            file_list_json TEXT
        );
        CREATE INDEX idx_reps_entry ON representations(entry_id);
        CREATE INDEX idx_reps_attachment ON representations(attachment_id);

        CREATE TABLE applications (
            app_key TEXT PRIMARY KEY,
            display_name TEXT NOT NULL,
            icon_key TEXT,
            last_seen_at TEXT NOT NULL
        );

        CREATE TABLE occurrences (
            id TEXT PRIMARY KEY,
            entry_id TEXT NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
            app_key TEXT REFERENCES applications(app_key),
            method TEXT NOT NULL,
            confidence TEXT NOT NULL,
            captured_at TEXT NOT NULL
        );
        CREATE INDEX idx_occ_entry ON occurrences(entry_id, captured_at DESC);
        CREATE INDEX idx_occ_app ON occurrences(app_key);

        CREATE TABLE categories (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL UNIQUE,
            color_hex TEXT NOT NULL,
            icon_name TEXT NOT NULL,
            sort_order INTEGER NOT NULL,
            hidden INTEGER NOT NULL DEFAULT 0,
            is_system INTEGER NOT NULL DEFAULT 0
        );

        CREATE TABLE category_memberships (
            category_id TEXT NOT NULL REFERENCES categories(id) ON DELETE CASCADE,
            entry_id TEXT NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
            PRIMARY KEY (category_id, entry_id)
        );
        CREATE INDEX idx_cm_entry ON category_memberships(entry_id);

        CREATE TABLE settings (
            key TEXT PRIMARY KEY,
            value_json TEXT NOT NULL
        );

        CREATE TABLE key_bindings (
            platform TEXT PRIMARY KEY,
            profile_json TEXT NOT NULL
        );

        CREATE TABLE search_index (
            entry_id TEXT PRIMARY KEY REFERENCES entries(id) ON DELETE CASCADE,
            searchable_text TEXT NOT NULL
        );

        CREATE VIRTUAL TABLE search_fts USING fts5(
            entry_id UNINDEXED,
            searchable_text,
            tokenize='unicode61'
        );",
    )?;
    Ok(())
}

fn update_search_index(
    tx: &Transaction<'_>,
    entry_id: &str,
    searchable_text: &str,
) -> Result<(), StorageError> {
    tx.execute(
        "INSERT INTO search_index (entry_id, searchable_text) VALUES (?1, ?2)
         ON CONFLICT(entry_id) DO UPDATE SET searchable_text = excluded.searchable_text",
        params![entry_id, searchable_text],
    )?;
    tx.execute(
        "DELETE FROM search_fts WHERE entry_id = ?1",
        params![entry_id],
    )?;
    tx.execute(
        "INSERT INTO search_fts (entry_id, searchable_text) VALUES (?1, ?2)",
        params![entry_id, searchable_text],
    )?;
    Ok(())
}

fn sweep_unreferenced_attachment_rows(tx: &Transaction<'_>) -> Result<Vec<String>, StorageError> {
    let mut stmt = tx.prepare(
        "SELECT id, rel_path FROM attachments a
         WHERE NOT EXISTS (SELECT 1 FROM representations r WHERE r.attachment_id = a.id)",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut ids = Vec::new();
    let mut rels = Vec::new();
    for r in rows {
        let (id, rel) = r?;
        ids.push(id);
        rels.push(rel);
    }
    drop(stmt);

    for id in ids {
        tx.execute("DELETE FROM attachments WHERE id = ?1", params![id])?;
    }
    Ok(rels)
}

fn row_to_entry_shell(row: &rusqlite::Row<'_>) -> rusqlite::Result<Entry> {
    let id: String = row.get(0)?;
    let kind_str: String = row.get(1)?;
    let content_version: i64 = row.get(2)?;
    let payload_hash: String = row.get(3)?;
    let summary: String = row.get(4)?;
    let char_count: i64 = row.get(5)?;
    let line_count: i64 = row.get(6)?;
    let byte_size: i64 = row.get(7)?;
    let pinned: i32 = row.get(8)?;
    let favorited: i32 = row.get(9)?;
    let locked: i32 = row.get(10)?;
    let is_sensitive: i32 = row.get(11)?;
    let created_str: String = row.get(12)?;
    let copied_str: String = row.get(13)?;

    let created_at = DateTime::parse_from_rfc3339(&created_str)
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now());
    let last_copied_at = DateTime::parse_from_rfc3339(&copied_str)
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or(created_at);

    Ok(Entry {
        id: EntryId(id),
        kind: ContentKind::parse_str(&kind_str).unwrap_or(ContentKind::Text),
        content_version: content_version.max(1) as u64,
        payload_hash,
        summary,
        char_count: char_count.max(0) as usize,
        line_count: line_count.max(0) as usize,
        byte_size: byte_size.max(0) as u64,
        pinned: pinned != 0,
        favorited: favorited != 0,
        locked: locked != 0,
        is_sensitive: is_sensitive != 0,
        created_at,
        last_copied_at,
        representations: Vec::new(),
        occurrences: Vec::new(),
        category_ids: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use snipark_domain::{build_summary, compute_payload_hash};

    #[test]
    fn refuses_legacy_schema_without_modifying_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("snipark.db");
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 INSERT INTO meta (key, value) VALUES ('schema_version', '99');",
            )
            .unwrap();
        }
        let before = fs::read(&db_path).unwrap();
        let res = Storage::open(dir.path());
        assert!(matches!(
            res,
            Err(StorageError::UnsupportedFormatVersion { .. })
        ));
        let after = fs::read(&db_path).unwrap();
        assert_eq!(before, after, "legacy DB bytes must never be altered");
    }

    #[test]
    fn deduplicates_content_and_preserves_multi_source_and_cjk_search() {
        let dir = tempfile::tempdir().unwrap();
        let mut storage = Storage::open(dir.path()).unwrap();

        let text = "剪贴板测试工具 Snipark";
        let reps = vec![Representation::plain_text(text)];
        let hash = compute_payload_hash(ContentKind::Text, &reps);
        let (summary, chars, lines) = build_summary(text, 120);

        let app1 = SourceApp {
            app_key: "com.vscode".into(),
            display_name: "VS Code".into(),
            icon_key: None,
        };
        let app2 = SourceApp {
            app_key: "com.chrome".into(),
            display_name: "Chrome".into(),
            icon_key: None,
        };

        let t1 = Utc::now();
        let (id1, dedup1) = storage
            .store_captured_entry(
                ContentKind::Text,
                &hash,
                &summary,
                chars,
                lines,
                text.len() as u64,
                false,
                t1,
                reps.clone(),
                Some(&app1),
                SourceMethod::ClipboardOwner,
                SourceConfidence::Exact,
                true,
            )
            .unwrap();
        assert!(!dedup1);

        let (id2, dedup2) = storage
            .store_captured_entry(
                ContentKind::Text,
                &hash,
                &summary,
                chars,
                lines,
                text.len() as u64,
                false,
                t1 + Duration::seconds(5),
                reps,
                Some(&app2),
                SourceMethod::ForegroundWindow,
                SourceConfidence::Inferred,
                true,
            )
            .unwrap();
        assert!(dedup2);
        assert_eq!(id1, id2);

        // Single-char and two-char Chinese queries MUST hit!
        for q in ["剪", "贴板", "Snipark 剪"] {
            let found = storage
                .query_entries(&EntryQuery {
                    search_query: q.into(),
                    ..Default::default()
                })
                .unwrap();
            assert_eq!(found.len(), 1, "query {q:?} should match");
            assert_eq!(found[0].occurrences.len(), 2);
        }

        // Filtering by either source matches the deduplicated record
        let by_vscode = storage
            .query_entries(&EntryQuery {
                source: SourceFilter::Apps(vec!["com.vscode".into()]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(by_vscode.len(), 1);
    }

    #[test]
    fn deleting_category_preserves_entries_and_other_memberships() {
        let dir = tempfile::tempdir().unwrap();
        let mut storage = Storage::open(dir.path()).unwrap();

        let text = "category test item";
        let reps = vec![Representation::plain_text(text)];
        let hash = compute_payload_hash(ContentKind::Text, &reps);
        let (id, _) = storage
            .store_captured_entry(
                ContentKind::Text,
                &hash,
                text,
                text.len(),
                1,
                text.len() as u64,
                false,
                Utc::now(),
                reps,
                None,
                SourceMethod::Unknown,
                SourceConfidence::Unknown,
                true,
            )
            .unwrap();

        let c1 = storage
            .create_custom_category("Work", "#1854B4", "tag")
            .unwrap();
        let c2 = storage
            .create_custom_category("Snippets", "#047857", "code")
            .unwrap();
        storage.add_entry_to_category(&id, &c1.id).unwrap();
        storage.add_entry_to_category(&id, &c2.id).unwrap();

        storage.delete_custom_category(&c1.id).unwrap();
        let entry = storage.get_entry(&id).unwrap().unwrap();
        assert_eq!(entry.category_ids, vec![c2.id]);
    }

    #[test]
    fn batch_hydrates_multiple_entries_with_reps_occurrences_and_categories() {
        let dir = tempfile::tempdir().unwrap();
        let mut storage = Storage::open(dir.path()).unwrap();

        let empty = storage.query_entries(&EntryQuery::default()).unwrap();
        assert!(empty.is_empty());

        let c_alpha = storage
            .create_custom_category("Alpha", "#1854B4", "tag")
            .unwrap();
        let c_beta = storage
            .create_custom_category("Beta", "#047857", "code")
            .unwrap();
        let app1 = SourceApp {
            app_key: "com.one".into(),
            display_name: "App One".into(),
            icon_key: None,
        };
        let app2 = SourceApp {
            app_key: "com.two".into(),
            display_name: "App Two".into(),
            icon_key: None,
        };

        let base = Utc::now();
        let mut ids = Vec::new();
        for i in 0..3 {
            let text = format!("batch entry {i}");
            let html = format!("<p>{text}</p>");
            let reps = vec![
                Representation::plain_text(&text),
                Representation {
                    format: "text/html".into(),
                    payload: RepresentationPayload::Html { html },
                },
            ];
            let hash = compute_payload_hash(ContentKind::Text, &reps);
            let (id, _) = storage
                .store_captured_entry(
                    ContentKind::Text,
                    &hash,
                    &text,
                    text.len(),
                    1,
                    text.len() as u64,
                    false,
                    base + Duration::seconds(i),
                    reps,
                    Some(&app1),
                    SourceMethod::ClipboardOwner,
                    SourceConfidence::Exact,
                    true,
                )
                .unwrap();
            ids.push(id);
        }

        // Add a second occurrence to entry 1 (making it newest and having 2 occurrences)
        let text1 = "batch entry 1";
        let reps1 = vec![
            Representation::plain_text(text1),
            Representation {
                format: "text/html".into(),
                payload: RepresentationPayload::Html {
                    html: "<p>batch entry 1</p>".into(),
                },
            },
        ];
        let hash1 = compute_payload_hash(ContentKind::Text, &reps1);
        let (_, dedup) = storage
            .store_captured_entry(
                ContentKind::Text,
                &hash1,
                text1,
                text1.len(),
                1,
                text1.len() as u64,
                false,
                base + Duration::seconds(10),
                reps1,
                Some(&app2),
                SourceMethod::ForegroundWindow,
                SourceConfidence::Inferred,
                true,
            )
            .unwrap();
        assert!(dedup);

        storage.add_entry_to_category(&ids[1], &c_beta.id).unwrap();
        storage.add_entry_to_category(&ids[1], &c_alpha.id).unwrap();
        storage.add_entry_to_category(&ids[2], &c_alpha.id).unwrap();

        let entries = storage.query_entries(&EntryQuery::default()).unwrap();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].id, ids[1]);
        assert_eq!(entries[1].id, ids[2]);
        assert_eq!(entries[2].id, ids[0]);

        assert_eq!(entries[0].representations.len(), 2);
        assert_eq!(entries[0].occurrences.len(), 2);
        assert_eq!(
            entries[0].occurrences[0].app.as_ref().unwrap().app_key,
            "com.two"
        );
        assert_eq!(
            entries[0].occurrences[1].app.as_ref().unwrap().app_key,
            "com.one"
        );
        assert_eq!(entries[0].category_ids.len(), 2);
        assert!(entries[0].category_ids.contains(&c_alpha.id));
        assert!(entries[0].category_ids.contains(&c_beta.id));

        assert_eq!(entries[1].representations.len(), 2);
        assert_eq!(entries[1].occurrences.len(), 1);
        assert_eq!(entries[1].category_ids, vec![c_alpha.id]);

        assert_eq!(entries[2].representations.len(), 2);
        assert_eq!(entries[2].occurrences.len(), 1);
        assert!(entries[2].category_ids.is_empty());
    }
}
