pub mod annotation;
pub mod model;
pub mod ocr;
pub mod pin;
pub mod ports;
pub mod raster;
pub mod scroll_stitch;
pub mod selection;

pub use annotation::{
    AnnotationDocument, AnnotationId, AnnotationItem, AnnotationKind, AnnotationTool,
    DEFAULT_PALETTE, RgbaColor,
};
pub use model::{
    CaptureError, CaptureMode, DisplaySnapshot, PermissionState, PixelBuffer, PixelRect,
    WindowSnapRect,
};
pub use ocr::{OcrError, OcrLine, OcrResult, OcrWord};
pub use pin::{
    MAX_PIN_OPACITY, MAX_PIN_SCALE, MAX_PIN_TEXT_CHARS, MIN_PIN_OPACITY, MIN_PIN_SCALE, PinContent,
    PinId, PinItemState, clamp_pin_opacity, clamp_pin_scale, parse_color_pin_text,
    sanitize_pin_text,
};
pub use ports::{OcrEnginePort, PinClipboardContent, SaveFileDialogPort, ScreenCapturePort};
pub use raster::{
    MosaicBlock, TextRasterizer, compute_mosaic_blocks, extract_magnifier_patch,
    flatten_annotations,
};
pub use scroll_stitch::{
    SCROLL_PREVIEW_CHROME_PX, ScrollStitcher, StitchConfig, StitchStepOutcome,
    compute_scroll_preview_window_size,
};
pub use selection::{ResizeHandle, SelectionState, hit_test_window_stack};
