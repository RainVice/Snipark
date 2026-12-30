use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use snipark_domain::{Category, ContentKind, FileRef, SourceApp, SourceConfidence, SourceMethod};

use crate::crypto::WrappedGroupKey;

pub const SYNC_PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncedImageMeta {
    pub attachment_id: String,
    pub sha256: String,
    pub byte_size: u64,
    pub width: u32,
    pub height: u32,
    pub mime: String,
    #[serde(default)]
    pub thumbnail_png_b64: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SyncedRepresentation {
    PlainText { text: String },
    Html { html: String },
    Rtf { rtf: String },
    ImageMeta(SyncedImageMeta),
    FileList { files: Vec<FileRef> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncedEntryPayload {
    pub entry_id: String,
    pub kind: ContentKind,
    pub content_version: u64,
    pub payload_hash: String,
    pub summary: String,
    pub char_count: usize,
    pub line_count: usize,
    pub byte_size: u64,
    pub pinned: bool,
    pub favorited: bool,
    pub locked: bool,
    pub is_sensitive: bool,
    pub created_at: DateTime<Utc>,
    pub last_copied_at: DateTime<Utc>,
    pub occurrence_id: String,
    pub source_app: Option<SourceApp>,
    pub source_method: SourceMethod,
    pub source_confidence: SourceConfidence,
    pub origin_device_id: String,
    pub origin_device_name: String,
    pub representations: Vec<SyncedRepresentation>,
    pub category_ids: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryFlagField {
    Pinned,
    Favorited,
    Locked,
}

impl EntryFlagField {
    pub fn field_name(self) -> &'static str {
        match self {
            Self::Pinned => "pinned",
            Self::Favorited => "favorited",
            Self::Locked => "locked",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum SyncOp {
    UpsertEntry(Box<SyncedEntryPayload>),
    SetEntryFlag {
        entry_id: String,
        field: EntryFlagField,
        value: bool,
    },
    SetEntryCategory {
        entry_id: String,
        category_id: String,
        present: bool,
    },
    UpsertCategory(Category),
    DeleteCategory {
        category_id: String,
    },
    DeleteEntryGlobal {
        entry_id: String,
    },
    RotateKey {
        new_epoch: u64,
        wrapped_keys: Vec<WrappedGroupKey>,
    },
    FileTransferOffer {
        transfer_id: String,
        file_name: String,
        byte_size: u64,
        sha256: String,
    },
}

impl SyncOp {
    pub fn op_kind(&self) -> &'static str {
        match self {
            Self::UpsertEntry(_) => "upsert_entry",
            Self::SetEntryFlag { .. } => "set_entry_flag",
            Self::SetEntryCategory { .. } => "set_entry_category",
            Self::UpsertCategory(_) => "upsert_category",
            Self::DeleteCategory { .. } => "delete_category",
            Self::DeleteEntryGlobal { .. } => "delete_entry_global",
            Self::RotateKey { .. } => "rotate_key",
            Self::FileTransferOffer { .. } => "file_transfer_offer",
        }
    }
}

/// Encrypted envelope carried over authenticated LAN sync.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncryptedEnvelope {
    pub protocol_version: u32,
    pub event_id: String,
    pub origin_device_id: String,
    pub entity_id: String,
    pub op_kind: String,
    pub hlc_ts_ms: i64,
    pub hlc_counter: u32,
    pub key_epoch: u64,
    pub nonce_b64: String,
    pub ciphertext_b64: String,
}
