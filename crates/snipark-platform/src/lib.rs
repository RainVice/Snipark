mod capture_os;
pub mod hotkey;
pub mod icon;
pub mod ppocr;
pub mod single_instance;
pub mod tray;

#[cfg(target_os = "windows")]
mod win_common;
#[cfg(target_os = "windows")]
mod windows_capture;
#[cfg(target_os = "windows")]
mod windows_impl;
#[cfg(target_os = "windows")]
mod windows_ocr;
#[cfg(target_os = "windows")]
mod windows_record;

#[cfg(target_os = "macos")]
mod macos_capture;
#[cfg(target_os = "macos")]
mod macos_common;
#[cfg(target_os = "macos")]
mod macos_impl;
#[cfg(target_os = "macos")]
mod macos_ocr;
#[cfg(target_os = "macos")]
mod macos_record;

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
mod linux_capture;
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
mod linux_impl;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::SyncSender;

use raw_window_handle::RawWindowHandle;

use snipark_application::PlatformClipboardBridge;
use snipark_domain::ClipboardSnapshot;

pub use capture_os::{
    configure_capture_overlay_window, configure_pin_window, configure_scroll_frame_window,
    configure_scroll_hud_window, create_native_ocr_engine, create_ocr_engine_and_manager,
    create_save_file_dialog_port, create_screen_capture_port, create_screen_recording_port,
    open_external_url, open_path_in_os, position_capture_overlay_window_physical,
    reveal_in_file_manager, write_file_ref_to_os_clipboard, write_png_to_os_clipboard,
    write_text_to_os_clipboard,
};
pub use hotkey::{GlobalHotkeyAction, HotkeyApplyError, NativeHotkeyController};
pub use ppocr::SelectableOcrEngine;
pub use single_instance::SingleInstanceGuard;
pub use tray::{NativeTrayController, TrayAction, TrayStatus};

#[derive(Debug)]
pub enum ListenerEvent {
    Snapshot(ClipboardSnapshot),
    ReadFailed,
}

/// Returns the unified Snipark application data directory (single source of disk persistence).
pub fn app_data_dir() -> PathBuf {
    if let Some(proj) = directories::ProjectDirs::from("io.github.rainvice", "Snipark", "Snipark") {
        return proj.data_local_dir().to_path_buf();
    }
    std::env::temp_dir().join("Snipark")
}

/// Compile-time OS helper for UI crates to avoid scattered `#[cfg(target_os = ...)]` blocks.
pub const fn is_macos() -> bool {
    cfg!(target_os = "macos")
}

/// Compile-time OS helper for UI crates to avoid scattered `#[cfg(target_os = ...)]` blocks.
pub const fn is_windows() -> bool {
    cfg!(target_os = "windows")
}

/// Returns `true` when the active platform synthesizes in-process desktop refraction textures
/// instead of delegating glass rendering to native AppKit views (`NSGlassEffectView` / `NSVisualEffectView`).
pub const fn uses_custom_glass_backdrop() -> bool {
    cfg!(target_os = "windows")
}

/// Queries the OS "Reduce Motion" / client-area animation accessibility preference.
pub fn prefers_reduced_motion() -> bool {
    #[cfg(target_os = "windows")]
    {
        windows_impl::prefers_reduced_motion()
    }
    #[cfg(target_os = "macos")]
    {
        macos_impl::prefers_reduced_motion()
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        false
    }
}

/// Returns `true` if Snipark holds OS accessibility trust required for caret detection,
/// auto-scrolling wheel synthesis, and auto-paste. Always `true` on Windows/Linux.
pub fn has_accessibility_permission() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos_impl::has_accessibility_permission()
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

/// Queries accessibility trust and triggers the native macOS Accessibility prompt if not granted.
pub fn request_accessibility_permission() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos_impl::request_accessibility_permission()
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

/// Opens macOS System Settings directly to Privacy & Security -> Accessibility.
pub fn open_accessibility_settings() {
    #[cfg(target_os = "macos")]
    {
        macos_impl::open_accessibility_settings();
    }
}

/// Returns `true` if Snipark holds OS Screen Recording trust required for macOS screen capture.
/// Always `true` on Windows/Linux (no macOS TCC Screen Recording gate).
pub fn has_screen_recording_permission() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos_capture::has_screen_recording_permission()
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

/// Triggers the native macOS Screen Recording TCC registration/prompt so Snipark appears in
/// System Settings -> Privacy & Security -> Screen & System Audio Recording.
pub fn request_screen_recording_permission() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos_capture::request_screen_recording_permission()
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

/// Opens macOS System Settings directly to Privacy & Security -> Screen & System Audio Recording.
pub fn open_screen_recording_settings() {
    #[cfg(target_os = "macos")]
    {
        macos_capture::open_screen_recording_settings();
    }
}

/// Returns the global top-left logical window origin `(x, y)` directly from the native OS window.
/// On macOS this avoids GPUI's display-local `window.bounds().origin` on secondary monitors.
pub fn native_window_logical_origin(raw: RawWindowHandle) -> Option<(f32, f32)> {
    #[cfg(target_os = "macos")]
    {
        macos_impl::native_window_logical_origin(raw)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = raw;
        None
    }
}

/// Reliably surfaces and activates the Settings window (bringing the `Accessory` app to front on
/// macOS without pulling windows from other Spaces).
pub fn activate_settings_window(raw: RawWindowHandle) {
    #[cfg(target_os = "macos")]
    {
        macos_impl::activate_settings_window(raw);
    }
    #[cfg(target_os = "windows")]
    {
        windows_impl::activate_settings_window(raw);
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = raw;
    }
}

/// Shows a native blocking fatal error dialog so GUI-subsystem builds (Windows `windows_subsystem`
/// and macOS `.app`) never exit silently on startup failure.
pub fn show_fatal_error_dialog(title: &str, message: &str) {
    #[cfg(target_os = "windows")]
    {
        windows_impl::show_fatal_error_dialog(title, message);
    }
    #[cfg(target_os = "macos")]
    {
        macos_impl::show_fatal_error_dialog(title, message);
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        eprintln!("{title}: {message}");
    }
}

pub fn create_platform_bridge() -> Arc<dyn PlatformClipboardBridge> {
    #[cfg(target_os = "windows")]
    {
        Arc::new(windows_impl::WindowsPlatformBridge::new())
    }
    #[cfg(target_os = "macos")]
    {
        Arc::new(macos_impl::MacosPlatformBridge::new())
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        Arc::new(linux_impl::LinuxPlatformBridge::default())
    }
}

pub fn start_clipboard_listener(
    tx: SyncSender<ListenerEvent>,
    stop_flag: Arc<AtomicBool>,
    wake: Arc<dyn Fn() + Send + Sync>,
) -> Option<std::thread::JoinHandle<()>> {
    #[cfg(target_os = "windows")]
    {
        Some(windows_impl::spawn_clipboard_listener(tx, stop_flag, wake))
    }
    #[cfg(target_os = "macos")]
    {
        Some(macos_impl::spawn_clipboard_listener(tx, stop_flag, wake))
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = (tx, stop_flag, wake);
        None
    }
}

/// Parses the raw platform display identifier embedded in a [`DisplayWorkArea::id`]
/// (`"hmonitor:<id>"` on Windows, `"cgdisplay:<id>"` on macOS) so callers can pass
/// `WindowOptions::display_id` to GPUI.
pub fn display_id_from_work_area(id: &str) -> Option<u64> {
    id.strip_prefix("hmonitor:")
        .or_else(|| id.strip_prefix("cgdisplay:"))
        .and_then(|s| s.parse::<u64>().ok())
}

/// Parses width and height directly from a PNG file's 24-byte IHDR header without decoding pixels.
pub fn png_header_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    const PNG_SIG: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
    if bytes.len() < 24 || bytes[..8] != PNG_SIG {
        return None;
    }
    let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    if w > 0 && h > 0 { Some((w, h)) } else { None }
}

/// Raw top-down RGBA8 desktop backdrop pixels captured behind a floating window immediately
/// before it becomes visible, used by the pure-Rust Liquid Glass refraction engine.
#[derive(Debug, Clone)]
pub struct BackdropRgba {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Returns `true` when the host OS provides a native real-time Liquid Glass view (macOS 26+ `NSGlassEffectView`).
pub fn has_native_liquid_glass() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos_impl::has_native_liquid_glass()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// Captures the live desktop pixels behind `logical_bounds` (in virtual-screen logical DIPs)
/// on platforms that render optical Liquid Glass in-process (Windows 10/11).
/// Returns `None` on macOS (uses native `NSGlassEffectView` / `NSVisualEffectView` with zero
/// Screen Recording permission prompt) and headless Linux.
pub fn capture_screen_region_rgba(
    logical_bounds: snipark_domain::Rect,
    scale_factor: f32,
) -> Option<BackdropRgba> {
    #[cfg(target_os = "windows")]
    {
        windows_impl::capture_screen_region_rgba(logical_bounds, scale_factor)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (logical_bounds, scale_factor);
        None
    }
}

/// Captures the full monitor `work_area` (in virtual-screen logical DIPs) on Windows via a single
/// fast `BitBlt` downsampled directly to at most `960px` wide (~1/2 resolution, `<3ms`, `~1MB` RAM)
/// so floating panels and the Settings window can synthesize real-time 60+ fps Liquid Glass while
/// dragging without per-frame screen captures. Returns `None` on non-Windows platforms.
pub fn capture_monitor_backdrop_rgba(
    work_area: snipark_domain::Rect,
    scale_factor: f32,
) -> Option<BackdropRgba> {
    #[cfg(target_os = "windows")]
    {
        windows_impl::capture_monitor_backdrop_rgba(work_area, scale_factor)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (work_area, scale_factor);
        None
    }
}

/// Captures the live desktop pixels directly behind a visible window identified by `window_token`
/// (Win32 `HWND` integer from [`native_window_token`]) downsampled to `max_dim` on the longest
/// edge (`<1.2ms`, `~300KB` RAM). Safe to invoke on background threads; intended for Windows
/// windows with `WDA_EXCLUDEFROMCAPTURE` active so DWM transparently excludes Snipark itself.
/// Returns `None` on non-Windows platforms or when the window is minimized/hidden.
pub fn capture_window_backdrop_downsampled(
    window_token: usize,
    max_dim: u32,
) -> Option<BackdropRgba> {
    #[cfg(target_os = "windows")]
    {
        windows_impl::capture_window_backdrop_downsampled(window_token, max_dim)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (window_token, max_dim);
        None
    }
}

/// Captures a clean snapshot of Snipark's own rendered window content on Windows so in-window
/// sliding Liquid Glass lens droplets (e.g. Settings segmented controls, MainPanel category strip,
/// Capture tool/property/slider tracks) refract live controls underneath with zero flickering.
/// When `local_subrect` is `Some(rect)`, captures ONLY that window-local logical sub-region.
pub fn capture_own_window_region_rgba(
    raw: RawWindowHandle,
    shadow_pad_logical: f32,
    scale_factor: f32,
    capture_excluded: bool,
    local_subrect: Option<snipark_domain::Rect>,
) -> Option<BackdropRgba> {
    #[cfg(target_os = "windows")]
    {
        windows_impl::capture_own_window_region_rgba(
            raw,
            shadow_pad_logical,
            scale_factor,
            capture_excluded,
            local_subrect,
        )
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (
            raw,
            shadow_pad_logical,
            scale_factor,
            capture_excluded,
            local_subrect,
        );
        None
    }
}

/// P07: Configure menu-bar / accessory mode on macOS so no Dock icon appears.
pub fn configure_accessory_app() {
    #[cfg(target_os = "macos")]
    macos_impl::configure_accessory_app();
}

/// P09 / M2: Apply floating window traits (topmost, borderless tool window on Windows;
/// fullscreen-auxiliary + native `NSGlassEffectView` on macOS 26+).
/// Returns `true` when OS-level screen-capture exclusion (`WDA_EXCLUDEFROMCAPTURE`) is active so
/// live backdrop sampling can read through the window without flickering.
pub fn configure_floating_window(
    raw: RawWindowHandle,
    is_bubble: bool,
    glass: &snipark_domain::GlassSettings,
) -> bool {
    #[cfg(target_os = "macos")]
    {
        macos_impl::configure_floating_window(raw, is_bubble, glass);
        false
    }
    #[cfg(target_os = "windows")]
    {
        windows_impl::configure_floating_window(raw, is_bubble, glass)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = (raw, is_bubble, glass);
        false
    }
}

/// Configures the Settings window frame and native glass surface.
/// Returns `true` when OS-level screen-capture exclusion (`WDA_EXCLUDEFROMCAPTURE`) is active.
pub fn configure_settings_window(
    raw: RawWindowHandle,
    is_glass: bool,
    is_dark: bool,
    allow_screen_capture: bool,
) -> bool {
    #[cfg(target_os = "macos")]
    {
        let _ = allow_screen_capture;
        macos_impl::configure_settings_window(raw, is_glass, is_dark);
        false
    }
    #[cfg(target_os = "windows")]
    {
        windows_impl::configure_settings_window(raw, is_glass, is_dark, allow_screen_capture)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = (raw, is_glass, is_dark, allow_screen_capture);
        false
    }
}

/// Toggles native maximize / restore state on the custom borderless Windows Settings window.
/// Returns `true` if handled natively.
pub fn toggle_window_maximize(raw: RawWindowHandle) -> bool {
    #[cfg(target_os = "windows")]
    {
        windows_impl::toggle_window_maximize(raw)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = raw;
        false
    }
}

/// Promotes our floating popup window to OS foreground when summoned from a global hotkey
/// or system tray click (bypassing Windows `SetForegroundWindow` restrictions and activating the
/// macOS `Accessory` app without pulling windows from other Spaces).
pub fn force_activate_floating_window(raw: RawWindowHandle) -> bool {
    #[cfg(target_os = "windows")]
    {
        windows_impl::force_activate_floating_window(raw)
    }
    #[cfg(target_os = "macos")]
    {
        macos_impl::force_activate_floating_window(raw)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = raw;
        false
    }
}

/// Extracts an opaque OS window identity token (`HWND` on Windows, `NSWindow*` on macOS)
/// used for authoritative foreground/focus checks across dual floating windows.
pub fn native_window_token(raw: RawWindowHandle) -> Option<usize> {
    #[cfg(target_os = "windows")]
    {
        windows_impl::native_window_token(raw)
    }
    #[cfg(target_os = "macos")]
    {
        macos_impl::native_window_token(raw)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = raw;
        None
    }
}

/// Returns `true` if the OS-authoritative foreground/key window matches any token in `tokens`.
pub fn is_any_floating_window_foreground(tokens: &[usize]) -> bool {
    #[cfg(target_os = "windows")]
    {
        windows_impl::is_any_floating_window_foreground(tokens)
    }
    #[cfg(target_os = "macos")]
    {
        macos_impl::is_any_floating_window_foreground(tokens)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = tokens;
        true
    }
}

/// Samples OS mouse button state against our live floating windows.
/// Returns `(button_down, outside_all)` where `outside_all` is `true` iff a left/right button is
/// currently held and the OS cursor lies outside the visible card bounds (`window_rect` inset by
/// `shadow_pad_logical`) of every live floating window in `tokens`.
pub fn sample_floating_pointer_click(tokens: &[usize], shadow_pad_logical: f32) -> (bool, bool) {
    #[cfg(target_os = "windows")]
    {
        windows_impl::sample_floating_pointer_click(tokens, shadow_pad_logical)
    }
    #[cfg(target_os = "macos")]
    {
        macos_impl::sample_floating_pointer_click(tokens, shadow_pad_logical)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = (tokens, shadow_pad_logical);
        (false, false)
    }
}

/// Positions a floating popup window directly at `logical_bounds` (in virtual-screen top-left
/// logical coordinates) on both Windows (`SetWindowPos` compensating any non-client border) and
/// macOS (`NSWindow::setFrame_display` preserving exact top-left anchoring without bottom-left jump).
pub fn position_floating_window(
    raw: RawWindowHandle,
    logical_bounds: snipark_domain::Rect,
    scale_factor: f32,
) {
    #[cfg(target_os = "windows")]
    {
        windows_impl::position_floating_window(raw, logical_bounds, scale_factor);
    }
    #[cfg(target_os = "macos")]
    {
        macos_impl::position_floating_window(raw, logical_bounds, scale_factor);
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = (raw, logical_bounds, scale_factor);
    }
}

/// Cloaks a hidden floating popup window via DWM and shows it off-screen on Windows so GPUI
/// renders Frame 1 into DirectComposition before [`reveal_floating_window`] makes it visible.
pub fn prepare_cloaked_floating_window(raw: RawWindowHandle) {
    #[cfg(target_os = "windows")]
    {
        windows_impl::prepare_cloaked_floating_window(raw);
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = raw;
    }
}

/// Reveals a prepared/hidden floating window on Windows (uncloaks DWM) or macOS (`orderFrontRegardless`
/// + optional app/key activation with first-responder restore).
pub fn reveal_floating_window(raw: RawWindowHandle, activate: bool) -> bool {
    #[cfg(target_os = "windows")]
    {
        windows_impl::reveal_floating_window(raw, activate)
    }
    #[cfg(target_os = "macos")]
    {
        macos_impl::reveal_floating_window(raw, activate)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = (raw, activate);
        false
    }
}

/// Raises a floating HUD window (e.g. `ScrollToolbarView`) to the top of the topmost Z-order
/// without activating it or stealing keyboard/wheel focus from the scrolling target app.
pub fn raise_floating_window(raw: RawWindowHandle) {
    #[cfg(target_os = "windows")]
    {
        windows_capture::raise_floating_window(raw);
    }
    #[cfg(target_os = "macos")]
    {
        macos_capture::raise_floating_window(raw);
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = raw;
    }
}

/// Signals the background clipboard listener thread to exit cleanly without blocking on shutdown.
pub fn signal_clipboard_listener_stop() {
    #[cfg(target_os = "windows")]
    {
        windows_impl::signal_clipboard_listener_stop();
    }
}

/// Hints the OS to release freed idle heap pages back to the system when all Snipark windows
/// are closed (Scheme A: keeps tray-only background memory footprint minimal).
pub fn trim_idle_working_set() {
    #[cfg(target_os = "windows")]
    {
        windows_impl::trim_idle_working_set();
    }
    #[cfg(target_os = "macos")]
    {
        macos_impl::trim_idle_working_set();
    }
}

/// Filters out invisible / shell-overlay Win32 top-level windows (e.g. `Windows.UI.Core.CoreWindow`,
/// `Shell_TrayWnd`, `Progman`, `WorkerW`, tooltips, click-through `WS_EX_TRANSPARENT` overlays) so
/// screenshot hover window-snap never locks onto giant invisible ghost layers on Windows 10/11.
pub fn is_ignored_windows_snap_class(class_name: &str, ex_style: u32, has_title: bool) -> bool {
    const WS_EX_TRANSPARENT: u32 = 0x0000_0020;
    const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;

    if (ex_style & WS_EX_TRANSPARENT) != 0 {
        return true;
    }
    if matches!(
        class_name,
        "Progman"
            | "WorkerW"
            | "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "Windows.UI.Core.CoreWindow"
            | "EdgeUiInputTopWndClass"
            | "DummyDWMListenerWindow"
            | "ForegroundStaging"
            | "ApplicationManager_DesktopShellWindow"
            | "MultitaskingViewFrame"
            | "Xaml_WindowedPopupClass"
            | "PopupHost"
            | "tooltips_class32"
            | "IME"
            | "MSCTFIME UI"
    ) {
        return true;
    }
    if (ex_style & WS_EX_TOOLWINDOW) != 0 && !has_title {
        return true;
    }
    false
}

/// Encodes PNG bytes into both Windows `CF_DIB` (24-bit BGR) and `CF_DIBV5` (32-bit BGRA with alpha)
/// clipboard payloads so every Windows app (Chromium, Electron, Office, WeChat, Paint, legacy Win32)
/// receives an immediately pasteable bitmap with zero format conversion failures.
pub fn encode_png_to_dib_and_dibv5(png: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let decoded = image::load_from_memory(png).ok()?.to_rgba8();
    let (w, h) = (decoded.width(), decoded.height());
    if w == 0 || h == 0 {
        return None;
    }
    let raw = decoded.as_raw();

    // 1. CF_DIB (40-byte BITMAPINFOHEADER + bottom-up 24-bit BGR, alpha-composited onto white)
    let row_stride_24 = (w as usize * 3).div_ceil(4) * 4;
    let img_bytes_24 = row_stride_24.checked_mul(h as usize)?;
    let mut dib = Vec::with_capacity(40 + img_bytes_24);
    dib.extend_from_slice(&40u32.to_le_bytes()); // biSize
    dib.extend_from_slice(&(w as i32).to_le_bytes()); // biWidth
    dib.extend_from_slice(&(h as i32).to_le_bytes()); // biHeight (positive = bottom-up)
    dib.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    dib.extend_from_slice(&24u16.to_le_bytes()); // biBitCount
    dib.extend_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
    dib.extend_from_slice(&(img_bytes_24 as u32).to_le_bytes()); // biSizeImage
    dib.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    dib.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    dib.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    dib.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

    let pad_24 = row_stride_24 - (w as usize * 3);
    for y in (0..h as usize).rev() {
        let row_start = y * (w as usize) * 4;
        for x in 0..w as usize {
            let idx = row_start + x * 4;
            let (r, g, b, a) = (raw[idx], raw[idx + 1], raw[idx + 2], raw[idx + 3]);
            let (cr, cg, cb) = if a == 255 {
                (r, g, b)
            } else {
                let alpha = u16::from(a);
                let inv = 255 - alpha;
                (
                    ((u16::from(r) * alpha + 255 * inv) / 255) as u8,
                    ((u16::from(g) * alpha + 255 * inv) / 255) as u8,
                    ((u16::from(b) * alpha + 255 * inv) / 255) as u8,
                )
            };
            dib.push(cb);
            dib.push(cg);
            dib.push(cr);
        }
        dib.resize(dib.len() + pad_24, 0);
    }

    // 2. CF_DIBV5 (124-byte BITMAPV5HEADER + bottom-up 32-bit BGRA preserving alpha channel)
    let img_bytes_32 = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
    let mut dibv5 = Vec::with_capacity(124 + img_bytes_32);
    dibv5.extend_from_slice(&124u32.to_le_bytes()); // bV5Size
    dibv5.extend_from_slice(&(w as i32).to_le_bytes()); // bV5Width
    dibv5.extend_from_slice(&(h as i32).to_le_bytes()); // bV5Height (bottom-up)
    dibv5.extend_from_slice(&1u16.to_le_bytes()); // bV5Planes
    dibv5.extend_from_slice(&32u16.to_le_bytes()); // bV5BitCount
    dibv5.extend_from_slice(&3u32.to_le_bytes()); // bV5Compression = BI_BITFIELDS
    dibv5.extend_from_slice(&(img_bytes_32 as u32).to_le_bytes()); // bV5SizeImage
    dibv5.extend_from_slice(&0i32.to_le_bytes()); // bV5XPelsPerMeter
    dibv5.extend_from_slice(&0i32.to_le_bytes()); // bV5YPelsPerMeter
    dibv5.extend_from_slice(&0u32.to_le_bytes()); // bV5ClrUsed
    dibv5.extend_from_slice(&0u32.to_le_bytes()); // bV5ClrImportant
    dibv5.extend_from_slice(&0x00FF_0000u32.to_le_bytes()); // bV5RedMask
    dibv5.extend_from_slice(&0x0000_FF00u32.to_le_bytes()); // bV5GreenMask
    dibv5.extend_from_slice(&0x0000_00FFu32.to_le_bytes()); // bV5BlueMask
    dibv5.extend_from_slice(&0xFF00_0000u32.to_le_bytes()); // bV5AlphaMask
    dibv5.extend_from_slice(&0x7352_4742u32.to_le_bytes()); // bV5CSType = LCS_sRGB ('sRGB')
    dibv5.extend_from_slice(&[0u8; 36]); // bV5Endpoints (CIEXYZTRIPLE)
    dibv5.extend_from_slice(&0u32.to_le_bytes()); // bV5GammaRed
    dibv5.extend_from_slice(&0u32.to_le_bytes()); // bV5GammaGreen
    dibv5.extend_from_slice(&0u32.to_le_bytes()); // bV5GammaBlue
    dibv5.extend_from_slice(&4u32.to_le_bytes()); // bV5Intent = LCS_GM_IMAGES
    dibv5.extend_from_slice(&0u32.to_le_bytes()); // bV5ProfileData
    dibv5.extend_from_slice(&0u32.to_le_bytes()); // bV5ProfileSize
    dibv5.extend_from_slice(&0u32.to_le_bytes()); // bV5Reserved
    debug_assert_eq!(dibv5.len(), 124);

    for y in (0..h as usize).rev() {
        let row_start = y * (w as usize) * 4;
        for x in 0..w as usize {
            let idx = row_start + x * 4;
            dibv5.push(raw[idx + 2]); // B
            dibv5.push(raw[idx + 1]); // G
            dibv5.push(raw[idx]); // R
            dibv5.push(raw[idx + 3]); // A
        }
    }

    Some((dib, dibv5))
}

/// Encodes a list of file paths into a Windows `CF_HDROP` (`DROPFILES` + double-null UTF-16LE)
/// clipboard payload.
pub fn encode_hdrop_bytes(paths: &[String]) -> Option<Vec<u8>> {
    let valid: Vec<&str> = paths
        .iter()
        .map(String::as_str)
        .filter(|p| !p.trim().is_empty())
        .collect();
    if valid.is_empty() {
        return None;
    }

    // Standard Win32 `DROPFILES` layout (20 bytes):
    // pFiles: u32 (20), pt.x: i32 (0), pt.y: i32 (0), fNC: i32 (0), fWide: i32 (1)
    let mut buf =
        Vec::with_capacity(20 + valid.iter().map(|p| (p.len() + 1) * 2).sum::<usize>() + 2);
    buf.extend_from_slice(&20u32.to_le_bytes()); // pFiles
    buf.extend_from_slice(&0i32.to_le_bytes()); // pt.x
    buf.extend_from_slice(&0i32.to_le_bytes()); // pt.y
    buf.extend_from_slice(&0i32.to_le_bytes()); // fNC = FALSE
    buf.extend_from_slice(&1i32.to_le_bytes()); // fWide = TRUE (UTF-16)

    for path in valid {
        for unit in path.encode_utf16() {
            buf.extend_from_slice(&unit.to_le_bytes());
        }
        buf.extend_from_slice(&0u16.to_le_bytes());
    }
    // Final double-null terminator
    buf.extend_from_slice(&0u16.to_le_bytes());
    Some(buf)
}

/// Platform-neutral metadata describing the focused target window/control for smart paste routing.
#[derive(Debug, Clone, Copy, Default)]
pub struct TargetMetadata<'a> {
    pub process_name: Option<&'a str>,
    pub bundle_id: Option<&'a str>,
    pub window_class: Option<&'a str>,
    pub focus_child_class: Option<&'a str>,
    pub uia_control_type: Option<i32>,
    pub uia_class_name: Option<&'a str>,
    pub uia_aria_role: Option<&'a str>,
    pub uia_has_value_pattern: bool,
    pub uia_has_text_pattern: bool,
}

/// Pure classifier mapping Win32 / UIA / macOS bundle metadata into [`TargetInputKind`].
/// Conservative toward `RichOrUnknown` so rich-text/AI chat/browser editors never lose native
/// image/file pasting, while strictly plain-text controls (terminals, Notepad, Win32 Edit,
/// URL/search bars, single-line ValuePattern inputs) automatically receive file/image paths.
pub fn classify_target_input_kind(
    meta: &TargetMetadata<'_>,
) -> snipark_application::TargetInputKind {
    use snipark_application::TargetInputKind;

    let proc_lower = meta.process_name.unwrap_or("").trim().to_ascii_lowercase();
    let bundle_lower = meta.bundle_id.unwrap_or("").trim().to_ascii_lowercase();
    let win_cls = meta.window_class.unwrap_or("").trim();
    let child_cls = meta.focus_child_class.unwrap_or("").trim();
    let uia_cls = meta.uia_class_name.unwrap_or("").trim();
    let aria = meta.uia_aria_role.unwrap_or("").trim().to_ascii_lowercase();

    // 1. File managers / desktop surfaces accept file drops (including screenshot .png files)
    //    UNLESS the user is focused inside Explorer's address/search Edit control!
    let is_explorer_shell = matches!(
        win_cls,
        "CabinetWClass" | "ExploreWClass" | "Progman" | "WorkerW"
    ) || proc_lower == "finder"
        || bundle_lower == "com.apple.finder";

    let child_is_plain_edit = child_cls.eq_ignore_ascii_case("Edit")
        || child_cls.eq_ignore_ascii_case("ComboBox")
        || child_cls.eq_ignore_ascii_case("Scintilla")
        || child_cls.eq_ignore_ascii_case("RichEditD2DPT");

    if is_explorer_shell {
        if child_is_plain_edit
            || matches!(aria.as_str(), "searchbox" | "combobox" | "textbox")
            || meta.uia_control_type == Some(50004) // UIA_EditControlTypeId
            || meta.uia_control_type == Some(50003)
        // UIA_ComboBoxControlTypeId
        {
            return TargetInputKind::PlainTextOnly;
        }
        return TargetInputKind::FileManager;
    }

    // 2. Dedicated terminals and plain-text editors (locale-safe via bundle ID on macOS)
    let is_plain_bundle = matches!(
        bundle_lower.as_str(),
        "com.apple.terminal"
            | "com.googlecode.iterm2"
            | "com.mitchellh.ghostty"
            | "net.kovidgoyal.kitty"
            | "org.alacritty"
            | "com.github.wez.wezterm"
            | "co.zeit.hyper"
            | "org.tabby"
    ) || bundle_lower.starts_with("dev.warp.")
        || bundle_lower.starts_with("com.sublimetext.");

    if is_plain_bundle
        || matches!(
            proc_lower.as_str(),
            "windowsterminal"
                | "wt"
                | "cmd"
                | "powershell"
                | "pwsh"
                | "conhost"
                | "mintty"
                | "alacritty"
                | "wezterm-gui"
                | "wezterm"
                | "kitty"
                | "hyper"
                | "tabby"
                | "putty"
                | "mobaxterm"
                | "notepad"
                | "notepad++"
                | "sublime_text"
                | "terminal"
                | "iterm2"
                | "warp"
                | "ghostty"
        )
        || matches!(
            win_cls,
            "ConsoleWindowClass"
                | "CASCADIA_HOSTING_WINDOW_CLASS"
                | "mintty"
                | "VirtualConsoleClass"
                | "Notepad"
        )
    {
        return TargetInputKind::PlainTextOnly;
    }

    // 3. Classic Win32 plain-text child controls (Run dialog, address bar, Scintilla, Win11 Notepad)
    if child_is_plain_edit {
        return TargetInputKind::PlainTextOnly;
    }

    // 4. UIA inspection for browsers / modern apps (address bars, search boxes, single-line inputs)
    if matches!(aria.as_str(), "searchbox" | "combobox" | "spinbutton") {
        return TargetInputKind::PlainTextOnly;
    }

    let uia_cls_lower = uia_cls.to_ascii_lowercase();
    if uia_cls_lower.contains("omnibox")
        || uia_cls_lower.contains("addressbar")
        || uia_cls_lower.contains("searchbox")
        || uia_cls_lower.contains("richeditd2dpt")
        || uia_cls_lower.contains("xterm")
        || uia_cls_lower.contains("termcontrol")
    {
        return TargetInputKind::PlainTextOnly;
    }

    // UIA_ComboBoxControlTypeId (50003) is strictly text
    if meta.uia_control_type == Some(50003) {
        return TargetInputKind::PlainTextOnly;
    }

    // Single-line UIA Edit control with ValuePattern only (no TextPattern document model)
    // reliably catches WinUI/XAML/browser single-line text boxes while leaving multiline
    // rich-text editors / contenteditable / AI chat inputs as RichOrUnknown.
    if meta.uia_control_type == Some(50004)
        && meta.uia_has_value_pattern
        && !meta.uia_has_text_pattern
    {
        return TargetInputKind::PlainTextOnly;
    }

    TargetInputKind::RichOrUnknown
}

#[cfg(test)]
mod tests {
    use snipark_application::TargetInputKind;

    use super::{
        TargetMetadata, classify_target_input_kind, display_id_from_work_area, encode_hdrop_bytes,
        encode_png_to_dib_and_dibv5, is_ignored_windows_snap_class, png_header_dimensions,
    };

    #[test]
    fn parses_platform_display_ids() {
        assert_eq!(display_id_from_work_area("hmonitor:65537"), Some(65537));
        assert_eq!(
            display_id_from_work_area("cgdisplay:69733382"),
            Some(69733382)
        );
        assert_eq!(display_id_from_work_area("screen-0"), None);
        assert_eq!(display_id_from_work_area("hmonitor:invalid"), None);
        assert_eq!(display_id_from_work_area("cgdisplay:invalid"), None);
    }

    #[test]
    fn encodes_png_into_valid_cf_dib_and_cf_dibv5_and_parses_ihdr() {
        // 3x2 RGBA image (odd width tests 4-byte scanline stride padding for 24-bit CF_DIB)
        let mut rgba = image::RgbaImage::new(3, 2);
        rgba.put_pixel(0, 0, image::Rgba([255, 0, 0, 255])); // top-left opaque red
        rgba.put_pixel(1, 0, image::Rgba([0, 255, 0, 128])); // semi-transparent green
        rgba.put_pixel(2, 1, image::Rgba([0, 0, 255, 255])); // bottom-right opaque blue

        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(rgba)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();

        assert_eq!(png_header_dimensions(&png), Some((3, 2)));
        assert_eq!(png_header_dimensions(b"not a png"), None);

        let (dib, dibv5) = encode_png_to_dib_and_dibv5(&png).expect("valid DIB payloads");
        // 24-bit 3px row = 9 bytes -> padded to 12 bytes * 2 rows = 24 bytes + 40-byte header = 64
        assert_eq!(dib.len(), 64);
        assert_eq!(u32::from_le_bytes(dib[0..4].try_into().unwrap()), 40);
        assert_eq!(u16::from_le_bytes(dib[14..16].try_into().unwrap()), 24);
        // Bottom row (y=1) is stored first in bottom-up DIB; pixel (2,1) is pure blue (B=255,G=0,R=0)
        assert_eq!(&dib[40 + 6..40 + 9], &[255, 0, 0]);

        // 32-bit 3x2 = 24 bytes + 124-byte BITMAPV5HEADER = 148
        assert_eq!(dibv5.len(), 148);
        assert_eq!(u32::from_le_bytes(dibv5[0..4].try_into().unwrap()), 124);
        assert_eq!(u16::from_le_bytes(dibv5[14..16].try_into().unwrap()), 32);
        // Top row (y=0) is stored second; pixel (1,0) keeps exact alpha=128
        assert_eq!(&dibv5[124 + 12 + 4..124 + 12 + 8], &[0, 255, 0, 128]);
    }

    #[test]
    fn encodes_utf16_hdrop_bytes_with_double_nul_terminator() {
        let bytes = encode_hdrop_bytes(&[
            "C:\\tmp\\shot.png".into(),
            "   ".into(),
            "C:\\tmp\\note.txt".into(),
        ])
        .expect("non-empty hdrop");
        assert_eq!(u32::from_le_bytes(bytes[0..4].try_into().unwrap()), 20);
        assert_eq!(i32::from_le_bytes(bytes[16..20].try_into().unwrap()), 1);
        assert!(bytes.ends_with(&[0, 0, 0, 0]));
        assert!(encode_hdrop_bytes(&[" ".into()]).is_none());
    }

    #[test]
    fn filters_windows_ghost_overlay_classes_for_snap() {
        assert!(is_ignored_windows_snap_class(
            "Windows.UI.Core.CoreWindow",
            0,
            true
        ));
        assert!(is_ignored_windows_snap_class("Shell_TrayWnd", 0, false));
        assert!(is_ignored_windows_snap_class("Progman", 0, true));
        assert!(is_ignored_windows_snap_class("AnyClass", 0x0000_0020, true));
        assert!(is_ignored_windows_snap_class(
            "AnyToolWnd",
            0x0000_0080,
            false
        ));
        assert!(!is_ignored_windows_snap_class(
            "Chrome_WidgetWin_1",
            0,
            true
        ));
        assert!(!is_ignored_windows_snap_class("CabinetWClass", 0, true));
    }

    #[test]
    fn classifies_plain_text_file_manager_and_rich_targets() {
        assert_eq!(
            classify_target_input_kind(&TargetMetadata {
                process_name: Some("WindowsTerminal"),
                window_class: Some("CASCADIA_HOSTING_WINDOW_CLASS"),
                uia_has_text_pattern: true,
                ..Default::default()
            }),
            TargetInputKind::PlainTextOnly
        );
        assert_eq!(
            classify_target_input_kind(&TargetMetadata {
                process_name: Some("explorer"),
                window_class: Some("CabinetWClass"),
                focus_child_class: Some("DirectUIHWND"),
                uia_control_type: Some(50008),
                ..Default::default()
            }),
            TargetInputKind::FileManager
        );
        assert_eq!(
            classify_target_input_kind(&TargetMetadata {
                process_name: Some("explorer"),
                window_class: Some("CabinetWClass"),
                focus_child_class: Some("Edit"),
                uia_control_type: Some(50004),
                uia_has_value_pattern: true,
                ..Default::default()
            }),
            TargetInputKind::PlainTextOnly
        );
        // Localized Chinese macOS Finder & Terminal recognized accurately via bundle ID
        assert_eq!(
            classify_target_input_kind(&TargetMetadata {
                process_name: Some("访达"),
                bundle_id: Some("com.apple.finder"),
                ..Default::default()
            }),
            TargetInputKind::FileManager
        );
        assert_eq!(
            classify_target_input_kind(&TargetMetadata {
                process_name: Some("终端"),
                bundle_id: Some("com.apple.Terminal"),
                ..Default::default()
            }),
            TargetInputKind::PlainTextOnly
        );
        assert_eq!(
            classify_target_input_kind(&TargetMetadata {
                process_name: Some("Warp"),
                bundle_id: Some("dev.warp.Warp-Stable"),
                ..Default::default()
            }),
            TargetInputKind::PlainTextOnly
        );
        assert_eq!(
            classify_target_input_kind(&TargetMetadata {
                process_name: Some("chrome"),
                window_class: Some("Chrome_WidgetWin_1"),
                uia_control_type: Some(50004),
                uia_class_name: Some("OmniboxViewViews"),
                uia_aria_role: Some("combobox"),
                uia_has_value_pattern: true,
                uia_has_text_pattern: true,
                ..Default::default()
            }),
            TargetInputKind::PlainTextOnly
        );
        // Multiline rich web/Electron chat box remains RichOrUnknown so images & files paste natively
        assert_eq!(
            classify_target_input_kind(&TargetMetadata {
                process_name: Some("Antigravity"),
                window_class: Some("Chrome_WidgetWin_1"),
                uia_control_type: Some(50004),
                uia_aria_role: Some("textbox"),
                uia_has_value_pattern: true,
                uia_has_text_pattern: true,
                ..Default::default()
            }),
            TargetInputKind::RichOrUnknown
        );
    }
}
