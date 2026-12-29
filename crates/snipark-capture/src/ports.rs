use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use snipark_domain::{CaptureSaveFormat, OcrEngineChoice, Point};

use crate::model::{
    CaptureError, DisplaySnapshot, PermissionState, PixelBuffer, PixelRect, WindowSnapRect,
};
use crate::ocr::{OcrError, OcrResult};
use crate::ocr_model::OcrModelInstallState;
use crate::recording::{RecordingControl, RecordingSessionConfig, RecordingSummary};
use crate::scroll_stitch::ScrollDirection;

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

    /// Sends a synthetic scroll wheel notch along `direction` (`Vertical` or `Horizontal`)
    /// targeting the window underneath `phys_pt` WITHOUT warping/hijacking the user's cursor.
    /// When `allow_send_input_fallback` is true, platforms may fall back to hardware wheel
    /// synthesis if cursor is already inside the target window and message posting had no effect.
    fn send_scroll_wheel_at(
        &self,
        phys_pt: (i32, i32),
        logical_pt: Point,
        delta_lines: i32,
        direction: ScrollDirection,
        allow_send_input_fallback: bool,
    ) -> Result<(), CaptureError>;

    /// Returns the OS cursor position in unified virtual physical pixels (Windows `GetCursorPos` /
    /// macOS `CGEvent::location`), used for exact cross-monitor dragging and non-intrusive auto-scroll.
    fn current_cursor_physical_pos(&self) -> Option<(i32, i32)> {
        None
    }

    /// Probes deep live UI elements directly beneath `phys_pt` inside the frontmost external
    /// window (`top_window_id`), returning rects from deepest element up to container.
    /// Called asynchronously off the UI thread during pre-selection hover snapping.
    fn probe_ui_elements_at(&self, _phys_pt: (i32, i32), _top_window_id: u64) -> Vec<PixelRect> {
        Vec::new()
    }

    fn read_os_clipboard_for_pin(&self) -> Result<Option<PinClipboardContent>, CaptureError>;
}

/// Narrow OS boundary implemented by `snipark-platform` for local OCR engines
/// (native OS OCR or user-downloaded offline PP-OCRv6 ONNX models).
pub trait OcrEnginePort: Send + Sync {
    fn engine_id(&self) -> &'static str;

    fn recognize(&self, image: &PixelBuffer) -> Result<OcrResult, OcrError>;
}

/// Narrow port for managing user-requested downloads/removals of optional PP-OCRv6 ONNX packs.
pub trait OcrModelManagerPort: Send + Sync {
    fn models_root_dir(&self) -> PathBuf;

    fn status(&self, choice: OcrEngineChoice) -> OcrModelInstallState;

    fn download(
        &self,
        choice: OcrEngineChoice,
        cancel: Arc<AtomicBool>,
        on_progress: Arc<dyn Fn(u64, u64) + Send + Sync>,
    ) -> Result<u64, String>;

    fn remove(&self, choice: OcrEngineChoice) -> Result<(), String>;
}

/// Active native MP4 recording session owned by a background worker thread.
pub trait Mp4RecordingSession: Send {
    fn finish(&mut self) -> Result<RecordingSummary, String>;

    fn cancel(&mut self);
}

/// Narrow OS boundary for native hardware-accelerated MP4 (H.264/AAC) recording, mic permission,
/// click-highlight button sampling, and free disk space queries.
pub trait ScreenRecordingPort: Send + Sync {
    fn supports_mp4(&self) -> bool;

    fn mic_permission_state(&self) -> PermissionState;

    fn request_mic_permission(&self) -> bool;

    fn open_mic_settings(&self);

    fn left_mouse_button_down(&self) -> bool;

    fn free_disk_bytes(&self, dir: &Path) -> Option<u64>;

    fn start_mp4_recording(
        &self,
        config: RecordingSessionConfig,
        control: Arc<RecordingControl>,
    ) -> Result<Box<dyn Mp4RecordingSession>, String>;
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
