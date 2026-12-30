pub mod classifier;
pub mod error;
pub mod geometry;
pub mod keybindings;
pub mod model;
pub mod settings;

pub use classifier::classify_representations;
pub use error::DomainError;
pub use geometry::{DisplayWorkArea, PlacementSide, Point, PreviewAnchorResult, Rect, Size};
pub use keybindings::{
    BindingScope, CommandId, KEYBINDING_FORMAT_VERSION, KeyBindingEntry, KeyChord,
    KeybindingProfile, Modifiers, current_platform_tag, is_function_key, is_macos_reserved_chord,
    normalize_key_name, unshift_key_symbol,
};
pub use model::{
    Category, CategoryFilter, ClipboardSnapshot, ContentKind, Entry, EntryId, FileRef,
    ImageAttachment, IngestOutcome, Occurrence, Representation, RepresentationPayload, SourceApp,
    SourceConfidence, SourceFilter, SourceMethod, SystemCategory, build_summary,
    compute_payload_hash,
};
pub use settings::{
    AppSettings, CaptureSaveFormat, CaptureSettings, GIF_FPS_OPTIONS, GIF_MAX_EDGE_OPTIONS,
    GIF_MAX_MB_OPTIONS, GIF_MAX_SECS_OPTIONS, GlassEngine, GlassSettings, LanguageSetting,
    MP4_FPS_OPTIONS, MP4_MAX_SECS_OPTIONS, Mp4Quality, OcrEngineChoice, PanelPlacementMode,
    PreviewDisplayMode, PrivacySettings, RecordingFormat, RecordingScale, RecordingSettings,
    RemoteSyncMode, ResolvedLocale, RetentionLimits, SyncSettings, ThemeMode, TranslationSettings,
    TranslationTargetLanguage,
};
