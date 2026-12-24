use std::path::PathBuf;

use snipark_domain::{CaptureSaveFormat, Point};

use crate::model::{
    CaptureError, DisplaySnapshot, PermissionState, PixelBuffer, PixelRect, WindowSnapRect,
};
use crate::ocr::{OcrError, OcrResult};

/// OS clipboard payload read directly by the platform adapter for `Ctrl+2` Pin Clipboard,
/// keeping capture completely decoupled from `ClipboardService` and history storage.
#[derive(Debug, Clone)]
pub enum PinClipboardContent {
    Image(PixelBuffer),
    Text(String),
}

/// Narrow OS boundary implemented by `snipark-platform` for screen capture and window snapping.
pub trait ScreenCapturePort: Send + Sync {
    fn permission_state(&self) -> PermissionState;

    fn open_permission_settings(&self);

    fn capture_all_displays(
        &self,
        exclude_window_tokens: &[usize],
    ) -> Result<Vec<DisplaySnapshot>, CaptureError>;

    fn capture_screen_pixel_rect(&self, rect: PixelRect) -> Result<PixelBuffer, CaptureError>;

    fn list_visible_windows(&self, exclude_pid: u32) -> Vec<WindowSnapRect>;

    fn send_scroll_wheel_at(
        &self,
        phys_pt: (i32, i32),
        logical_pt: Point,
        delta_lines: i32,
    ) -> Result<(), CaptureError>;

    fn read_os_clipboard_for_pin(&self) -> Result<Option<PinClipboardContent>, CaptureError>;
}

/// Narrow OS boundary implemented by `snipark-platform` for zero-bloat native OCR engines
/// (`Windows.Media.Ocr` on Windows, `Apple Vision` on macOS).
pub trait OcrEnginePort: Send + Sync {
    fn engine_id(&self) -> &'static str;

    fn recognize(&self, image: &PixelBuffer) -> Result<OcrResult, OcrError>;
}

/// Narrow OS boundary for saving exported images to disk.
pub trait SaveFileDialogPort: Send + Sync {
    fn pick_save_path(
        &self,
        suggested_name: &str,
        format: CaptureSaveFormat,
        initial_dir: Option<&str>,
    ) -> Option<PathBuf>;
}
