pub mod annotation;
pub mod model;
pub mod ocr;
pub mod ocr_model;
pub mod pin;
pub mod ports;
pub mod raster;
pub mod recording;
pub mod scroll_stitch;
pub mod selection;
pub mod smart_mosaic;

pub use annotation::{
    AdjustedAnnotationSize, AnnotationDocument, AnnotationHandle, AnnotationId, AnnotationItem,
    AnnotationKind, AnnotationTool, AnnotationToolGroup, DEFAULT_PALETTE, RgbaColor,
    ToolSizeMemory,
};
pub use model::{
    CaptureError, DisplaySnapshot, PermissionState, PixelBuffer, PixelRect, WindowSnapRect,
    composite_virtual_pixel_rect, sample_virtual_rgba,
};
pub use ocr::{OcrError, OcrLine, OcrResult, OcrWord};
pub use ocr_model::{
    OCR_MODEL_PACKS, OcrModelFileSpec, OcrModelInstallState, OcrModelPack, format_bytes_human,
    pack_for_engine,
};
pub use pin::{
    MAX_PIN_OPACITY, MAX_PIN_SCALE, MAX_PIN_TEXT_CHARS, MIN_PIN_OPACITY, MIN_PIN_SCALE, PinContent,
    PinId, PinItemState, clamp_pin_opacity, clamp_pin_scale, parse_color_pin_text,
    sanitize_pin_text,
};
pub use ports::{
    Mp4RecordingSession, OcrEnginePort, OcrModelManagerPort, PinClipboardContent,
    SaveFileDialogPort, ScreenCapturePort, ScreenRecordingPort,
};
pub use raster::{
    CaptureExportStyle, MosaicBlock, SpotlightHole, SpotlightVeilRect, TextRasterizer,
    apply_export_style, apply_gaussian_blur, compute_blur_preview_blocks, compute_mosaic_blocks,
    compute_mosaic_stroke_blocks, compute_spotlight_veil_rects, extract_magnifier_callout_patch,
    extract_virtual_magnifier_patch, flatten_annotations,
};
pub use recording::{
    CLICK_RIPPLE_DURATION_MS, ClickRipple, FRAME_QUEUE_BYTE_BUDGET, GifStreamEncoder,
    MIN_FREE_DISK_BYTES, RecordingControl, RecordingFrameQueue, RecordingPhase,
    RecordingSessionConfig, RecordingStopReason, RecordingSummary, composite_ripples_and_cursor,
    compute_output_dimensions, estimate_mp4_bitrate_bps, format_duration_mmss,
    suggested_recording_path,
};
pub use scroll_stitch::{
    SCROLL_PREVIEW_CHROME_PX, ScrollDirection, ScrollPreviewFrame, ScrollStitcher, StitchConfig,
    StitchStepOutcome, adaptive_scroll_notches, compute_scroll_preview_window_size,
    frame_motion_diff,
};
pub use selection::{ResizeHandle, SelectionState, frontmost_window_at, hit_test_window_stack};
pub use smart_mosaic::{
    MosaicMode, SensitiveKind, SmartMosaicBox, build_smart_mosaic_boxes, hit_test_smart_box,
    padded_mosaic_rect_virtual,
};
