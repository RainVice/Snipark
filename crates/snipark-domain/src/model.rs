use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct EntryId(pub String);

impl EntryId {
    pub fn new() -> Self {
        Self(Uuid::now_v7().to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for EntryId {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Display for EntryId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentKind {
    Text,
    Image,
    Link,
    File,
    Code,
}

impl ContentKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Image => "image",
            Self::Link => "link",
            Self::File => "file",
            Self::Code => "code",
        }
    }

    pub fn parse_str(s: &str) -> Option<Self> {
        match s {
            "text" => Some(Self::Text),
            "image" => Some(Self::Image),
            "link" => Some(Self::Link),
            "file" => Some(Self::File),
            "code" => Some(Self::Code),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceConfidence {
    Exact,
    Inferred,
    Unknown,
}

impl SourceConfidence {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Exact => "exact",
            Self::Inferred => "inferred",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse_str(s: &str) -> Option<Self> {
        match s {
            "exact" => Some(Self::Exact),
            "inferred" => Some(Self::Inferred),
            "unknown" => Some(Self::Unknown),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceMethod {
    ClipboardOwner,
    PasteboardDeclared,
    ForegroundWindow,
    InternalAction,
    Unknown,
}

impl SourceMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ClipboardOwner => "clipboard_owner",
            Self::PasteboardDeclared => "pasteboard_declared",
            Self::ForegroundWindow => "foreground_window",
            Self::InternalAction => "internal_action",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse_str(s: &str) -> Option<Self> {
        match s {
            "clipboard_owner" => Some(Self::ClipboardOwner),
            "pasteboard_declared" => Some(Self::PasteboardDeclared),
            "foreground_window" => Some(Self::ForegroundWindow),
            "internal_action" => Some(Self::InternalAction),
            "unknown" => Some(Self::Unknown),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SourceApp {
    pub app_key: String,
    pub display_name: String,
    pub icon_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Occurrence {
    pub id: String,
    pub entry_id: EntryId,
    pub app: Option<SourceApp>,
    pub method: SourceMethod,
    pub confidence: SourceConfidence,
    pub captured_at: DateTime<Utc>,
    #[serde(default)]
    pub origin_device_id: Option<String>,
    #[serde(default)]
    pub origin_device_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRef {
    pub path: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageAttachment {
    pub attachment_id: String,
    pub rel_path: String,
    pub sha256: String,
    pub byte_size: u64,
    pub width: u32,
    pub height: u32,
    pub mime: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RepresentationPayload {
    PlainText {
        text: String,
    },
    Html {
        html: String,
    },
    Rtf {
        rtf: String,
    },
    ImageBytes {
        bytes: Vec<u8>,
        width: u32,
        height: u32,
        mime: String,
    },
    ImageRef(ImageAttachment),
    FileList {
        files: Vec<FileRef>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Representation {
    pub format: String,
    pub payload: RepresentationPayload,
}

impl Representation {
    pub fn plain_text(text: impl Into<String>) -> Self {
        Self {
            format: "text/plain".to_string(),
            payload: RepresentationPayload::PlainText { text: text.into() },
        }
    }

    pub fn html(html: impl Into<String>) -> Self {
        Self {
            format: "text/html".to_string(),
            payload: RepresentationPayload::Html { html: html.into() },
        }
    }

    pub fn rtf(rtf: impl Into<String>) -> Self {
        Self {
            format: "text/rtf".to_string(),
            payload: RepresentationPayload::Rtf { rtf: rtf.into() },
        }
    }

    pub fn image_bytes(bytes: Vec<u8>, width: u32, height: u32, mime: impl Into<String>) -> Self {
        let mime_str = mime.into();
        Self {
            format: mime_str.clone(),
            payload: RepresentationPayload::ImageBytes {
                bytes,
                width,
                height,
                mime: mime_str,
            },
        }
    }

    pub fn image_ref(attachment: ImageAttachment) -> Self {
        Self {
            format: attachment.mime.clone(),
            payload: RepresentationPayload::ImageRef(attachment),
        }
    }

    pub fn file_list(files: Vec<FileRef>) -> Self {
        Self {
            format: "application/x-file-list".to_string(),
            payload: RepresentationPayload::FileList { files },
        }
    }

    pub fn byte_size(&self) -> u64 {
        match &self.payload {
            RepresentationPayload::PlainText { text } => text.len() as u64,
            RepresentationPayload::Html { html } => html.len() as u64,
            RepresentationPayload::Rtf { rtf } => rtf.len() as u64,
            RepresentationPayload::ImageBytes { bytes, .. } => bytes.len() as u64,
            RepresentationPayload::ImageRef(att) => att.byte_size,
            RepresentationPayload::FileList { files } => files
                .iter()
                .map(|f| (f.path.len() + f.name.len()) as u64)
                .sum(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub id: EntryId,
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
    pub representations: Vec<Representation>,
    pub occurrences: Vec<Occurrence>,
    pub category_ids: Vec<String>,
    #[serde(default)]
    pub ocr_text: Option<String>,
}

impl Entry {
    pub fn plain_text(&self) -> Option<&str> {
        self.representations.iter().find_map(|r| match &r.payload {
            RepresentationPayload::PlainText { text } => Some(text.as_str()),
            _ => None,
        })
    }

    pub fn html(&self) -> Option<&str> {
        self.representations.iter().find_map(|r| match &r.payload {
            RepresentationPayload::Html { html } => Some(html.as_str()),
            _ => None,
        })
    }

    pub fn rtf(&self) -> Option<&str> {
        self.representations.iter().find_map(|r| match &r.payload {
            RepresentationPayload::Rtf { rtf } => Some(rtf.as_str()),
            _ => None,
        })
    }

    pub fn image_attachment(&self) -> Option<&ImageAttachment> {
        self.representations.iter().find_map(|r| match &r.payload {
            RepresentationPayload::ImageRef(att) => Some(att),
            _ => None,
        })
    }

    pub fn file_refs(&self) -> Option<&[FileRef]> {
        self.representations.iter().find_map(|r| match &r.payload {
            RepresentationPayload::FileList { files } => Some(files.as_slice()),
            _ => None,
        })
    }

    pub fn latest_occurrence(&self) -> Option<&Occurrence> {
        self.occurrences.first()
    }

    /// Returns the occurrence matching any selected source filter app key, falling back to latest.
    pub fn matched_occurrence(&self, source_filter: &SourceFilter) -> Option<&Occurrence> {
        match source_filter {
            SourceFilter::Apps(keys) if !keys.is_empty() => self
                .occurrences
                .iter()
                .find(|occ| {
                    occ.app
                        .as_ref()
                        .is_some_and(|app| keys.iter().any(|k| k == &app.app_key))
                })
                .or_else(|| self.latest_occurrence()),
            SourceFilter::Unknown => self
                .occurrences
                .iter()
                .find(|occ| occ.app.is_none() || occ.confidence == SourceConfidence::Unknown)
                .or_else(|| self.latest_occurrence()),
            _ => self.latest_occurrence(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SystemCategory {
    All,
    Favorites,
    Text,
    Image,
    Link,
    File,
    Code,
}

impl SystemCategory {
    pub const ORDERED: [Self; 7] = [
        Self::All,
        Self::Favorites,
        Self::Text,
        Self::Image,
        Self::Link,
        Self::File,
        Self::Code,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::All => "sys:all",
            Self::Favorites => "sys:favorites",
            Self::Text => "sys:text",
            Self::Image => "sys:image",
            Self::Link => "sys:link",
            Self::File => "sys:file",
            Self::Code => "sys:code",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "sys:all" => Some(Self::All),
            "sys:favorites" => Some(Self::Favorites),
            "sys:text" => Some(Self::Text),
            "sys:image" => Some(Self::Image),
            "sys:link" => Some(Self::Link),
            "sys:file" => Some(Self::File),
            "sys:code" => Some(Self::Code),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Category {
    pub id: String,
    pub name: String,
    pub color_hex: String,
    pub icon_name: String,
    pub sort_order: i32,
    pub hidden: bool,
    pub is_system: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CategoryFilter {
    System(SystemCategory),
    Custom(String),
}

impl Default for CategoryFilter {
    fn default() -> Self {
        Self::System(SystemCategory::All)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SourceFilter {
    #[default]
    All,
    Unknown,
    Apps(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardSnapshot {
    pub representations: Vec<Representation>,
    pub captured_at: DateTime<Utc>,
    pub source_app: Option<SourceApp>,
    pub source_method: SourceMethod,
    pub source_confidence: SourceConfidence,
    pub is_sensitive: bool,
    pub operation_token: Option<String>,
    pub sequence_number: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IngestOutcome {
    Created(EntryId),
    Deduplicated(EntryId),
    SkippedPaused,
    SkippedBlacklisted,
    SkippedSensitive,
    SkippedSelfWrite,
    SkippedSizeExceeded { limit_bytes: u64, actual_bytes: u64 },
    SkippedEmpty,
}

/// Computes a deterministic SHA-256 content hash preserving exact newlines and formatting.
pub fn compute_payload_hash(kind: ContentKind, representations: &[Representation]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(kind.as_str().as_bytes());
    hasher.update([0u8]);

    let mut ordered: Vec<&Representation> = representations.iter().collect();
    ordered.sort_by(|a, b| a.format.cmp(&b.format));

    for rep in ordered {
        hasher.update(rep.format.as_bytes());
        hasher.update([1u8]);
        match &rep.payload {
            RepresentationPayload::PlainText { text } => {
                hasher.update(b"plain:");
                hasher.update(text.as_bytes());
            }
            RepresentationPayload::Html { html } => {
                hasher.update(b"html:");
                hasher.update(html.as_bytes());
            }
            RepresentationPayload::Rtf { rtf } => {
                hasher.update(b"rtf:");
                hasher.update(rtf.as_bytes());
            }
            RepresentationPayload::ImageBytes { bytes, .. } => {
                hasher.update(b"img:");
                hasher.update(bytes);
            }
            RepresentationPayload::ImageRef(att) => {
                hasher.update(b"img:");
                hasher.update(att.sha256.as_bytes());
            }
            RepresentationPayload::FileList { files } => {
                hasher.update(b"files:");
                for file in files {
                    hasher.update(file.path.as_bytes());
                    hasher.update([2u8]);
                }
            }
        }
        hasher.update([0u8]);
    }

    hex::encode(hasher.finalize())
}

/// Builds a compact single-line summary plus exact character count and line count.
pub fn build_summary(text: &str, max_chars: usize) -> (String, usize, usize) {
    let char_count = text.chars().count();
    let line_count = if text.is_empty() {
        0
    } else {
        text.lines().count().max(1)
    };

    let mut summary = String::new();
    let mut prev_ws = false;
    let mut emitted = 0usize;

    for ch in text.trim().chars() {
        if emitted >= max_chars {
            summary.push('…');
            break;
        }
        if ch.is_whitespace() {
            if !prev_ws {
                summary.push(' ');
                emitted += 1;
                prev_ws = true;
            }
        } else {
            summary.push(ch);
            emitted += 1;
            prev_ws = false;
        }
    }

    (summary, char_count, line_count)
}
