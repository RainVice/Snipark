use std::path::PathBuf;

use raw_window_handle::RawWindowHandle;
use snipark_capture::{
    CaptureError, DisplaySnapshot, OcrEnginePort, OcrError, OcrResult, PermissionState,
    PinClipboardContent, PixelBuffer, PixelRect, SaveFileDialogPort, ScreenCapturePort,
    ScrollDirection, WindowSnapRect,
};
use snipark_domain::{CaptureSaveFormat, Point};

pub struct PlatformScreenCapture;

impl ScreenCapturePort for PlatformScreenCapture {
    fn permission_state(&self) -> PermissionState {
        PermissionState::Granted
    }

    fn open_permission_settings(&self) {}

    fn capture_all_displays(
        &self,
        _exclude_window_tokens: &[usize],
    ) -> Result<Vec<DisplaySnapshot>, CaptureError> {
        Err(CaptureError::Unsupported(
            "native screen capture targets Windows and macOS".into(),
        ))
    }

    fn capture_screen_pixel_rect(&self, _rect: PixelRect) -> Result<PixelBuffer, CaptureError> {
        Err(CaptureError::Unsupported(
            "native region capture targets Windows and macOS".into(),
        ))
    }

    fn list_visible_windows(&self, _exclude_pid: u32) -> Vec<WindowSnapRect> {
        Vec::new()
    }

    fn send_scroll_wheel_at(
        &self,
        _phys_pt: (i32, i32),
        _logical_pt: Point,
        _delta_lines: i32,
        _direction: ScrollDirection,
        _allow_send_input_fallback: bool,
    ) -> Result<(), CaptureError> {
        Err(CaptureError::Unsupported(
            "auto-scroll wheel simulation targets Windows and macOS".into(),
        ))
    }

    fn read_os_clipboard_for_pin(&self) -> Result<Option<PinClipboardContent>, CaptureError> {
        Ok(None)
    }
}

pub struct PlatformSaveFileDialog;

impl SaveFileDialogPort for PlatformSaveFileDialog {
    fn pick_save_path(
        &self,
        suggested_name: &str,
        format: CaptureSaveFormat,
        initial_dir: Option<&str>,
    ) -> Option<PathBuf> {
        let dir = initial_dir
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                directories::UserDirs::new()
                    .and_then(|u| u.picture_dir().map(PathBuf::from))
                    .unwrap_or_else(std::env::temp_dir)
                    .join("Snipark")
            });
        Some(dir.join(format!("{suggested_name}.{}", format.extension())))
    }
}

pub fn configure_capture_overlay_window(_raw: RawWindowHandle) {}

pub fn position_capture_overlay_window_physical(_raw: RawWindowHandle, _phys_rect: PixelRect) {}

pub fn configure_pin_window(_raw: RawWindowHandle, _opacity: f32, _click_through: bool) {}

pub fn configure_scroll_hud_window(_raw: RawWindowHandle) {}

pub fn configure_scroll_frame_window(_raw: RawWindowHandle) {}

pub fn write_png_to_os_clipboard(_png: &[u8]) -> Result<(), String> {
    Err("clipboard image write is unavailable on headless Linux".into())
}

pub fn write_text_to_os_clipboard(_text: &str) -> Result<(), String> {
    Err("clipboard text write is unavailable on headless Linux".into())
}

pub struct LinuxUnavailableOcr;

impl OcrEnginePort for LinuxUnavailableOcr {
    fn engine_id(&self) -> &'static str {
        "linux-unavailable"
    }

    fn recognize(&self, _image: &PixelBuffer) -> Result<OcrResult, OcrError> {
        Err(OcrError::Unavailable)
    }
}
