pub mod error;
pub mod ports;
pub mod positioner;
pub mod service;
pub mod session;

pub use error::AppError;
pub use ports::{
    ClipboardWritePayload, ClipboardWriteReceipt, NoopPlatformBridge, PasteResult,
    PlatformClipboardBridge, TargetInputKind, TargetWindowContext,
};
pub use positioner::{
    CARET_GAP_PX, PREVIEW_GAP_PX, SCREEN_MARGIN_PX, compute_panel_bounds, compute_preview_bounds,
    find_display_for_point, resolve_display_for_panel,
};
pub use service::{
    CaptureMetrics, ClipboardService, DiagnosticReport, EntryImagePayload, RetentionApplyResult,
};
pub use session::{TranslationSession, TranslationViewState};
