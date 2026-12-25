pub mod annotation;
pub mod model;
pub mod ocr;
pub mod pin;
pub mod ports;
pub mod raster;
pub mod scroll_stitch;
pub mod selection;

pub use annotation::{
    AdjustedAnnotationSize, AnnotationDocument, AnnotationHandle, AnnotationId, AnnotationItem,
    AnnotationKind, AnnotationTool, AnnotationToolGroup, DEFAULT_PALETTE, RgbaColor,
    ToolSizeMemory,
};
pub use model::{
    CaptureError, CaptureMode, DisplaySnapshot, PermissionState, PixelBuffer, PixelRect,
    WindowSnapRect, composite_virtual_pixel_rect, sample_virtual_rgba,
};
pub use ocr::{OcrError, OcrLine, OcrResult, OcrWord};
pub use pin::{
    MAX_PIN_OPACITY, MAX_PIN_SCALE, MAX_PIN_TEXT_CHARS, MIN_PIN_OPACITY, MIN_PIN_SCALE, PinContent,
    PinId, PinItemState, clamp_pin_opacity, clamp_pin_scale, parse_color_pin_text,
    sanitize_pin_text,
};
pub use ports::{OcrEnginePort, PinClipboardContent, SaveFileDialogPort, ScreenCapturePort};
pub use raster::{
    CaptureExportStyle, MosaicBlock, SpotlightHole, SpotlightVeilRect, TextRasterizer,
    apply_export_style, apply_gaussian_blur, compute_blur_preview_blocks, compute_mosaic_blocks,
    compute_mosaic_stroke_blocks, compute_spotlight_veil_rects, extract_magnifier_callout_patch,
    extract_magnifier_patch, extract_virtual_magnifier_patch, flatten_annotations,
};
pub use scroll_stitch::{
    SCROLL_PREVIEW_CHROME_PX, ScrollDirection, ScrollPreviewFrame, ScrollStitcher, StitchConfig,
    StitchStepOutcome, adaptive_scroll_notches, compute_scroll_preview_window_size,
    frame_motion_diff,
};
pub use selection::{ResizeHandle, SelectionState, frontmost_window_at, hit_test_window_stack};
