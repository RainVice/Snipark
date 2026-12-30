pub mod classifier;
pub mod enhance;
pub mod error;
pub mod geometry;
pub mod keybindings;
pub mod model;
pub mod settings;

pub use classifier::classify_representations;
pub use enhance::{
    CodeLanguage, CodeToken, ColorFormat, LocalDateRange, ParsedColor, ParsedSearchQuery,
    TextTransform, TokenKind, TransformError, TypeFilter, apply_text_transform,
    detect_code_language, format_json_folded, matches_text_term, parse_color, parse_search_query,
    parse_search_query_at, parse_structured_json, preview_unix_timestamp_hint,
    preview_url_decode_hint, query_has_filter_syntax, tokenize_code,
};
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
    ResolvedLocale, RetentionLimits, SyncSettings, ThemeMode, TranslationProvider,
    TranslationSettings, TranslationTargetLanguage,
};
