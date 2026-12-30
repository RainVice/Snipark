use std::path::{Path, PathBuf};
use std::sync::Arc;

use raw_window_handle::RawWindowHandle;
use snipark_capture::{
    OcrEnginePort, OcrModelManagerPort, SaveFileDialogPort, ScreenCapturePort, ScreenRecordingPort,
};
use snipark_domain::OcrEngineChoice;

use crate::ppocr::{PpOcrModelManager, SelectableOcrEngine};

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

pub fn create_screen_recording_port() -> Arc<dyn ScreenRecordingPort> {
    #[cfg(target_os = "windows")]
    {
        Arc::new(crate::windows_record::PlatformScreenRecording)
    }
    #[cfg(target_os = "macos")]
    {
        Arc::new(crate::macos_record::PlatformScreenRecording)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        Arc::new(crate::linux_capture::PlatformScreenRecording)
    }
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

pub fn create_ocr_engine_and_manager(
    data_dir: &Path,
    initial_choice: OcrEngineChoice,
) -> (Arc<SelectableOcrEngine>, Arc<dyn OcrModelManagerPort>) {
    let models_root: PathBuf = data_dir.join("models");
    let native = create_native_ocr_engine();
    let engine = Arc::new(SelectableOcrEngine::new(
        native,
        models_root.clone(),
        initial_choice,
    ));
    let manager: Arc<dyn OcrModelManagerPort> =
        Arc::new(PpOcrModelManager::new(models_root, engine.clone()));
    (engine, manager)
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

/// Writes a single file reference (`CF_HDROP` on Windows, `NSURL` on macOS) to the OS clipboard.
pub fn write_file_ref_to_os_clipboard(path: &Path) -> Result<(), String> {
    backend::write_file_ref_to_os_clipboard(path)
}

/// Opens a saved media file with the OS default handler.
pub fn open_path_in_os(path: &Path) -> Result<(), String> {
    backend::open_path_in_os(path)
}

/// Opens the system file manager highlighting `path`.
pub fn reveal_in_file_manager(path: &Path) -> Result<(), String> {
    backend::reveal_in_file_manager(path)
}

/// Opens a verified external `https://` URL in the OS default browser.
pub fn open_external_url(url: &str) -> Result<(), String> {
    let trimmed = url.trim();
    if !trimmed.starts_with("https://") {
        return Err("only https:// URLs may be opened externally".into());
    }
    backend::open_external_url(trimmed)
}
