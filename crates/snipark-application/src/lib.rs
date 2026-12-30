pub mod error;
pub mod ports;
pub mod positioner;
pub mod service;
pub mod session;
pub mod updater;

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
pub use updater::{
    APP_VERSION, GITHUB_RELEASES_API_URL, GITHUB_RELEASES_WEB_URL, SemVer, UpdateAsset,
    UpdateCheckOutcome, UpdateError, UpdatePlatform, UpdateReleaseInfo, VerifiedUpdateFile,
    check_for_update, download_verified_update, is_newer_version, parse_sha256sums_for_file,
    validate_update_url,
};
