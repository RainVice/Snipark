use std::sync::Arc;

use raw_window_handle::RawWindowHandle;
use snipark_capture::{OcrEnginePort, SaveFileDialogPort, ScreenCapturePort};

#[cfg(target_os = "windows")]
use crate::windows_capture as backend;

#[cfg(target_os = "macos")]
use crate::macos_capture as backend;

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
use crate::linux_capture as backend;

pub fn create_screen_capture_port() -> Arc<dyn ScreenCapturePort> {
    Arc::new(backend::PlatformScreenCapture)
}

pub fn create_save_file_dialog_port() -> Arc<dyn SaveFileDialogPort> {
    Arc::new(backend::PlatformSaveFileDialog)
}

pub fn create_native_ocr_engine() -> Arc<dyn OcrEnginePort> {
    #[cfg(target_os = "windows")]
    {
        Arc::new(crate::windows_ocr::WindowsNativeOcr)
    }
    #[cfg(target_os = "macos")]
    {
        Arc::new(crate::macos_ocr::MacosVisionOcr)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        Arc::new(crate::linux_capture::LinuxUnavailableOcr)
    }
}

/// Configures a per-monitor fullscreen borderless screenshot overlay window.
pub fn configure_capture_overlay_window(raw: RawWindowHandle) {
    backend::configure_capture_overlay_window(raw);
}

/// Positions a fullscreen capture overlay directly at exact monitor bounds on Windows (physical
/// pixels covering taskbars 1:1) and macOS (AppKit full screen frame covering menu bar & notch).
pub fn position_capture_overlay_window_physical(
    raw: RawWindowHandle,
    phys_rect: snipark_capture::PixelRect,
) {
    backend::position_capture_overlay_window_physical(raw, phys_rect);
}

/// Configures an always-on-top borderless pin window (`opacity` in `[0.15, 1.0]`, optional click-through).
pub fn configure_pin_window(raw: RawWindowHandle, opacity: f32, click_through: bool) {
    backend::configure_pin_window(raw, opacity, click_through);
}

/// Configures the floating scrolling-screenshot control HUD so it stays on top and is excluded
/// from OS screen capture (`WDA_EXCLUDEFROMCAPTURE` / `NSWindowSharingType::None`).
pub fn configure_scroll_hud_window(raw: RawWindowHandle) {
    backend::configure_scroll_hud_window(raw);
}

/// Configures the transparent click-through capture frame shown around a scrolling-screenshot
/// region so user wheel input passes straight through and frames never pollute stitched pixels.
pub fn configure_scroll_frame_window(raw: RawWindowHandle) {
    backend::configure_scroll_frame_window(raw);
}

/// Writes an arbitrary PNG image directly to OS clipboard (used by standalone pins when desired).
pub fn write_png_to_os_clipboard(png: &[u8]) -> Result<(), String> {
    backend::write_png_to_os_clipboard(png)
}

/// Writes plain UTF-8 text directly to OS clipboard (used for color hex / OCR selection copy).
pub fn write_text_to_os_clipboard(text: &str) -> Result<(), String> {
    backend::write_text_to_os_clipboard(text)
}
