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
    BindingScope, CommandId, KeyBindingEntry, KeyChord, KeybindingProfile, Modifiers,
    current_platform_tag,
};
pub use model::{
    Category, CategoryFilter, ClipboardSnapshot, ContentKind, Entry, EntryId, FileRef,
    ImageAttachment, IngestOutcome, Occurrence, Representation, RepresentationPayload, SourceApp,
    SourceConfidence, SourceFilter, SourceMethod, SystemCategory, build_summary,
    compute_payload_hash,
};
pub use settings::{
    AppSettings, GlassEngine, GlassSettings, LanguageSetting, PanelPlacementMode,
    PreviewDisplayMode, PrivacySettings, ResolvedLocale, RetentionLimits, ThemeMode,
    TranslationSettings, TranslationTargetLanguage,
};
