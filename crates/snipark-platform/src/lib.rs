pub mod capture_os;
pub mod hotkey;
pub mod icon;
pub mod single_instance;
pub mod tray;

#[cfg(target_os = "windows")]
mod windows_capture;

#[cfg(target_os = "windows")]
mod windows_impl;

#[cfg(target_os = "windows")]
mod windows_ocr;

#[cfg(target_os = "macos")]
mod macos_capture;

#[cfg(target_os = "macos")]
mod macos_impl;

#[cfg(target_os = "macos")]
mod macos_ocr;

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
    configure_scroll_hud_window, create_native_ocr_engine, create_save_file_dialog_port,
    create_screen_capture_port, position_capture_overlay_window_physical,
    write_png_to_os_clipboard, write_text_to_os_clipboard,
};
pub use hotkey::NativeHotkeyController;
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
        Arc::new(linux_impl::LinuxPlatformBridge)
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
/// (e.g. `"hmonitor:12345"` on Windows) so callers can pass `WindowOptions::display_id` to GPUI.
pub fn display_id_from_work_area(id: &str) -> Option<u64> {
    id.strip_prefix("hmonitor:")?.parse::<u64>().ok()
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

/// Captures the **actual rendered pixels of Snipark's own window** so in-panel popovers and
/// segmented/category Liquid Glass lenses refract the real UI underneath — never the desktop
/// behind the window and never a fake proxy surface.
///
/// - When `local_subrect` is `None`: captures the full window interior inset by `shadow_pad_logical`
///   (used by MainPanel popovers).
/// - When `local_subrect` is `Some(rect)`: captures that exact window-local logical sub-rectangle
///   relative to the HWND top-left (used by segmented controls and category strip Snell lenses).
///
/// On Windows when `capture_excluded` is `true` (`WDA_EXCLUDEFROMCAPTURE`), briefly restores
/// `WDA_NONE` for a single compositor frame (`DwmFlush`, guarded by a process-wide mutex + `Drop`
/// guard so the background 20 FPS penetration loop never races and exclusion is always restored).
/// Returns `None` on macOS/Linux.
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

/// Configures OS-level window chrome for borderless floating overlay behavior:
/// - macOS: `CanJoinAllSpaces | FullScreenAuxiliary`, popup level, rounded layer, native `NSGlassEffectView` on macOS 26+
/// - Windows: `WS_EX_TOOLWINDOW | WS_EX_TOPMOST` + `DWMNCRP_DISABLED` + optional `WDA_EXCLUDEFROMCAPTURE`
///   for real-time 20 FPS desktop penetration capture.
///
/// Returns `true` when OS-level capture exclusion (`WDA_EXCLUDEFROMCAPTURE`) is active on this window.
pub fn configure_floating_window(
    raw: RawWindowHandle,
    is_bubble: bool,
    glass: &snipark_domain::GlassSettings,
) -> bool {
    #[cfg(target_os = "windows")]
    {
        windows_impl::configure_floating_window(raw, is_bubble, glass)
    }
    #[cfg(target_os = "macos")]
    {
        macos_impl::configure_floating_window(raw, is_bubble, glass);
        false
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = (raw, is_bubble, glass);
        false
    }
}

/// Reliably surfaces and activates a floating overlay window above active apps (including
/// dismissing Windows Search / overcoming Win32 foreground lock via `AttachThreadInput`).
/// Returns `true` when OS-level foreground focus is confirmed on this window.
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

/// Extracts an opaque non-dereferenced OS window identity token (Win32 `HWND` integer value or
/// AppKit `NSWindow` pointer address) for safe main-thread foreground comparisons.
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

/// Checks OS-authoritative foreground window ownership (`GetForegroundWindow` on Windows,
/// `NSApplication::isActive` + `keyWindow` on macOS) against our active floating window tokens.
/// Returns `true` if `tokens` is empty (unsupported platform) or if any token matches foreground.
pub fn is_any_floating_window_foreground(tokens: &[usize]) -> bool {
    if tokens.is_empty() {
        return true;
    }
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

/// Samples live pointer button state and whether the cursor lies outside all visible floating
/// window surfaces (after stripping transparent `shadow_pad_logical` margins).
/// Returns `(mouse_button_down, cursor_outside_all)`.
/// Used purely while the unpinned floating panel is open so clicking anywhere outside (including
/// transparent shadow edges, desktop, taskbar, or elevated windows) dismisses immediately without
/// installing any global OS hook.
pub fn sample_floating_pointer_click(tokens: &[usize], shadow_pad_logical: f32) -> (bool, bool) {
    if tokens.is_empty() {
        return (false, false);
    }
    #[cfg(target_os = "windows")]
    {
        windows_impl::sample_floating_pointer_click(tokens, shadow_pad_logical)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (tokens, shadow_pad_logical);
        (false, false)
    }
}

/// Applies exact virtual-screen physical positioning to a floating overlay window on Windows
/// compensating for Win32 non-client `border_offset` (`GetWindowRect - GetClientRect`) so the
/// client area aligns 1:1 with `logical_bounds` without right-edge clipping or backdrop drift.
pub fn position_floating_window(
    raw: RawWindowHandle,
    logical_bounds: snipark_domain::Rect,
    scale_factor: f32,
) {
    #[cfg(target_os = "windows")]
    {
        windows_impl::position_floating_window(raw, logical_bounds, scale_factor);
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (raw, logical_bounds, scale_factor);
    }
}

/// Temporarily cloaks a newly created borderless floating window (`DWMWA_CLOAK = 1`) and marks it
/// logically visible (`SW_SHOWNOACTIVATE`) on Windows so GPUI composites Frame 1 into the
/// transparent DirectComposition swapchain before uncloaking — completely eliminating the 1-frame
/// DWM top white border flash.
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

/// Uncloaks and reveals a floating window once its first transparent frame is ready, optionally
/// activating foreground keyboard focus (`activate = true` for MainPanel, `false` for PreviewBubble).
pub fn reveal_floating_window(raw: RawWindowHandle, activate: bool) -> bool {
    #[cfg(target_os = "windows")]
    {
        windows_impl::reveal_floating_window(raw, activate)
    }
    #[cfg(target_os = "macos")]
    {
        if activate {
            macos_impl::force_activate_floating_window(raw)
        } else {
            false
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = (raw, activate);
        false
    }
}

/// Raises a topmost floating window to the front of the topmost z-order without stealing focus
/// (used to keep `ScrollToolbarView` strictly above `ScrollPreviewView` whenever preview resizes).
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

/// Configures the Settings window OS backdrop, rounded corners, and optional Windows
/// `WDA_EXCLUDEFROMCAPTURE` display affinity (so real-time desktop penetration capture never
/// captures Snipark itself). Returns `true` when capture exclusion is active on this window.
pub fn configure_settings_window(
    raw: RawWindowHandle,
    is_glass: bool,
    is_dark: bool,
    allow_screen_capture: bool,
) -> bool {
    #[cfg(target_os = "windows")]
    {
        windows_impl::configure_settings_window(raw, is_glass, is_dark, allow_screen_capture)
    }
    #[cfg(target_os = "macos")]
    {
        let _ = allow_screen_capture;
        macos_impl::configure_settings_window(raw, is_glass, is_dark);
        false
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = (raw, is_glass, is_dark, allow_screen_capture);
        false
    }
}

/// Toggles window maximize / restore state cleanly on Windows (GPUI's built-in `zoom_window`
/// only issues `SW_MAXIMIZE` without restoring when already zoomed).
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

/// Signals the background clipboard listener thread to exit its blocking message loop cleanly.
pub fn signal_clipboard_listener_stop() {
    #[cfg(target_os = "windows")]
    {
        windows_impl::signal_clipboard_listener_stop();
    }
}

/// Trims idle OS working-set pages when no Snipark window is visible, keeping background RAM low.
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

/// Configures menu-bar / tray-only accessory mode on macOS (hides Dock icon, P07).
pub fn configure_accessory_app() {
    #[cfg(target_os = "macos")]
    {
        macos_impl::configure_accessory_app();
    }
}

/// Converts raw PNG bytes into BOTH Windows standard clipboard bitmap payloads:
/// - `cf_dib`: 24-bit bottom-up `BITMAPINFOHEADER` (`CF_DIB`, alpha composited onto white, 4-byte
///   aligned rows) for universal compatibility across WeChat, QQ, Office, Paint, legacy Win32, etc.
/// - `cf_dibv5`: 32-bit bottom-up BGRA `BITMAPV5HEADER` (`CF_DIBV5` with `BI_BITFIELDS` + `LCS_sRGB`)
///   preserving full alpha transparency for modern rich-text & Chromium/Electron targets.
pub fn encode_png_to_dib_and_dibv5(png: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let decoded = image::load_from_memory(png).ok()?.to_rgba8();
    let (w, h) = (decoded.width(), decoded.height());
    if w == 0 || h == 0 || w > 16384 || h > 16384 {
        return None;
    }

    // 1. 24-bit BGR bottom-up CF_DIB (4-byte padded scanlines, alpha composited on white)
    let row_bytes_24 = (w as usize) * 3;
    let stride_24 = (row_bytes_24 + 3) & !3;
    let img_size_24 = stride_24.checked_mul(h as usize)?;
    let mut dib = Vec::with_capacity(40 + img_size_24);
    dib.extend_from_slice(&40u32.to_le_bytes()); // biSize
    dib.extend_from_slice(&(w as i32).to_le_bytes()); // biWidth
    dib.extend_from_slice(&(h as i32).to_le_bytes()); // biHeight (>0 = bottom-up)
    dib.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    dib.extend_from_slice(&24u16.to_le_bytes()); // biBitCount
    dib.extend_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
    dib.extend_from_slice(&(img_size_24 as u32).to_le_bytes()); // biSizeImage
    dib.extend_from_slice(&3780i32.to_le_bytes()); // biXPelsPerMeter (~96 DPI)
    dib.extend_from_slice(&3780i32.to_le_bytes()); // biYPelsPerMeter
    dib.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    dib.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

    let raw = decoded.as_raw();
    let pad_bytes = stride_24 - row_bytes_24;
    for y in (0..h as usize).rev() {
        let row_start = y * (w as usize) * 4;
        for x in 0..w as usize {
            let idx = row_start + x * 4;
            let r = raw[idx] as u32;
            let g = raw[idx + 1] as u32;
            let b = raw[idx + 2] as u32;
            let a = raw[idx + 3] as u32;
            let inv_a = 255 - a;
            // Composite transparent pixels cleanly onto white background
            let out_b = ((b * a + 255 * inv_a) / 255) as u8;
            let out_g = ((g * a + 255 * inv_a) / 255) as u8;
            let out_r = ((r * a + 255 * inv_a) / 255) as u8;
            dib.push(out_b);
            dib.push(out_g);
            dib.push(out_r);
        }
        dib.resize(dib.len() + pad_bytes, 0);
    }

    // 2. 32-bit BGRA bottom-up CF_DIBV5 (124-byte BITMAPV5HEADER + full alpha channel)
    let img_size_32 = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
    let mut dibv5 = Vec::with_capacity(124 + img_size_32);
    dibv5.extend_from_slice(&124u32.to_le_bytes()); // bV5Size
    dibv5.extend_from_slice(&(w as i32).to_le_bytes()); // bV5Width
    dibv5.extend_from_slice(&(h as i32).to_le_bytes()); // bV5Height (>0 = bottom-up)
    dibv5.extend_from_slice(&1u16.to_le_bytes()); // bV5Planes
    dibv5.extend_from_slice(&32u16.to_le_bytes()); // bV5BitCount
    dibv5.extend_from_slice(&3u32.to_le_bytes()); // bV5Compression = BI_BITFIELDS
    dibv5.extend_from_slice(&(img_size_32 as u32).to_le_bytes()); // bV5SizeImage
    dibv5.extend_from_slice(&3780i32.to_le_bytes()); // bV5XPelsPerMeter
    dibv5.extend_from_slice(&3780i32.to_le_bytes()); // bV5YPelsPerMeter
    dibv5.extend_from_slice(&0u32.to_le_bytes()); // bV5ClrUsed
    dibv5.extend_from_slice(&0u32.to_le_bytes()); // bV5ClrImportant
    dibv5.extend_from_slice(&0x00FF_0000u32.to_le_bytes()); // bV5RedMask
    dibv5.extend_from_slice(&0x0000_FF00u32.to_le_bytes()); // bV5GreenMask
    dibv5.extend_from_slice(&0x0000_00FFu32.to_le_bytes()); // bV5BlueMask
    dibv5.extend_from_slice(&0xFF00_0000u32.to_le_bytes()); // bV5AlphaMask
    dibv5.extend_from_slice(&0x7352_4742u32.to_le_bytes()); // bV5CSType = LCS_sRGB ('sRGB')
    dibv5.extend_from_slice(&[0u8; 36]); // bV5Endpoints (CIEXYZTRIPLE = 36 bytes)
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

/// Pure classifier mapping Win32 / UIA target metadata into [`TargetInputKind`].
/// Conservative toward `RichOrUnknown` so rich-text/AI chat/browser editors never lose native
/// image/file pasting, while strictly plain-text controls (terminals, Notepad, Win32 Edit,
/// URL/search bars, single-line ValuePattern inputs) automatically receive file/image paths.
#[allow(clippy::too_many_arguments)]
pub fn classify_target_input_kind(
    process_name: Option<&str>,
    window_class: Option<&str>,
    focus_child_class: Option<&str>,
    uia_control_type: Option<i32>,
    uia_class_name: Option<&str>,
    uia_aria_role: Option<&str>,
    uia_has_value_pattern: bool,
    uia_has_text_pattern: bool,
) -> snipark_application::TargetInputKind {
    use snipark_application::TargetInputKind;

    let proc_lower = process_name.unwrap_or("").trim().to_ascii_lowercase();
    let win_cls = window_class.unwrap_or("").trim();
    let child_cls = focus_child_class.unwrap_or("").trim();
    let uia_cls = uia_class_name.unwrap_or("").trim();
    let aria = uia_aria_role.unwrap_or("").trim().to_ascii_lowercase();

    // 1. File managers / desktop surfaces accept file drops (including screenshot .png files)
    //    UNLESS the user is focused inside Explorer's address/search Edit control!
    let is_explorer_shell = matches!(
        win_cls,
        "CabinetWClass" | "ExploreWClass" | "Progman" | "WorkerW"
    ) || proc_lower == "finder";

    let child_is_plain_edit = child_cls.eq_ignore_ascii_case("Edit")
        || child_cls.eq_ignore_ascii_case("ComboBox")
        || child_cls.eq_ignore_ascii_case("Scintilla")
        || child_cls.eq_ignore_ascii_case("RichEditD2DPT");

    if is_explorer_shell {
        if child_is_plain_edit
            || matches!(aria.as_str(), "searchbox" | "combobox" | "textbox")
            || uia_control_type == Some(50004) // UIA_EditControlTypeId
            || uia_control_type == Some(50003)
        // UIA_ComboBoxControlTypeId
        {
            return TargetInputKind::PlainTextOnly;
        }
        return TargetInputKind::FileManager;
    }

    // 2. Dedicated terminals and plain-text editors
    if matches!(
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
    ) || matches!(
        win_cls,
        "ConsoleWindowClass"
            | "CASCADIA_HOSTING_WINDOW_CLASS"
            | "mintty"
            | "VirtualConsoleClass"
            | "Notepad"
    ) {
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
    if uia_control_type == Some(50003) {
        return TargetInputKind::PlainTextOnly;
    }

    // Single-line UIA Edit control with ValuePattern only (no TextPattern document model)
    // reliably catches WinUI/XAML/browser single-line text boxes while leaving multiline
    // rich-text editors / contenteditable / AI chat inputs as RichOrUnknown.
    if uia_control_type == Some(50004) && uia_has_value_pattern && !uia_has_text_pattern {
        return TargetInputKind::PlainTextOnly;
    }

    TargetInputKind::RichOrUnknown
}

/// Pure classifier identifying ghost, invisible, shell-host, or click-through Windows top-level
/// window classes that must be skipped during screenshot window & UI-element snapping (`G02`).
///
/// Specifically eliminates fullscreen invisible Windows 10/11 system windows such as
/// `Windows.UI.Core.CoreWindow` (`TextInputHost.exe`), `Progman`, `WorkerW`, IME/DWM helpers,
/// `WS_EX_TRANSPARENT` overlays, and untitled `WS_EX_TOOLWINDOW` helpers that otherwise sit at
/// `z_order = 0` and shadow every real application window beneath them.
pub fn is_ignored_windows_snap_class(class_name: &str, ex_style: u32, has_title: bool) -> bool {
    const WS_EX_TRANSPARENT_BIT: u32 = 0x0000_0020;
    const WS_EX_TOOLWINDOW_BIT: u32 = 0x0000_0080;

    if (ex_style & WS_EX_TRANSPARENT_BIT) != 0 {
        return true;
    }

    let cls = class_name.trim();
    if matches!(
        cls,
        "Progman"
            | "WorkerW"
            | "Windows.UI.Core.CoreWindow"
            | "EdgeUiInputTopWndClass"
            | "EdgeUiInputWndClass"
            | "DummyDWMListenerWindow"
            | "ApplicationManager_ImmersiveShellWindow"
            | "ForegroundStaging"
            | "Shell_LightDismissOverlay"
            | "Shell_InputSwitchTopLevelWindow"
            | "MultitaskingViewFrame"
            | "Xaml_WindowedPopupClass"
            | "NarratorHelperWindow"
            | "IME"
            | "MSCTFIME UI"
            | "Default IME"
            | "Ghost"
            | "tooltips_class32"
            | "SysShadow"
    ) {
        return true;
    }

    // Keep the Windows taskbar (`Shell_TrayWnd` / `Shell_SecondaryTrayWnd`) and titled floating
    // toolbars, while skipping invisible untitled helper tool windows (Electron/Chromium/tray apps).
    if (ex_style & WS_EX_TOOLWINDOW_BIT) != 0
        && !has_title
        && !matches!(cls, "Shell_TrayWnd" | "Shell_SecondaryTrayWnd")
    {
        return true;
    }

    false
}

#[cfg(test)]
mod tests {
    use snipark_application::TargetInputKind;

    use super::{
        classify_target_input_kind, display_id_from_work_area, encode_hdrop_bytes,
        encode_png_to_dib_and_dibv5,
    };

    #[test]
    fn parses_windows_hmonitor_display_ids() {
        assert_eq!(display_id_from_work_area("hmonitor:65537"), Some(65537));
        assert_eq!(display_id_from_work_area("screen-0"), None);
        assert_eq!(display_id_from_work_area("hmonitor:invalid"), None);
    }

    #[test]
    fn encodes_png_into_valid_cf_dib_and_cf_dibv5() {
        // 3x2 RGBA image (odd width tests 4-byte scanline stride padding for 24-bit CF_DIB)
        let mut rgba = image::RgbaImage::new(3, 2);
        rgba.put_pixel(0, 0, image::Rgba([255, 0, 0, 255])); // top-left opaque red
        rgba.put_pixel(1, 0, image::Rgba([0, 255, 0, 0])); // transparent -> white in CF_DIB, alpha=0 in DIBV5
        rgba.put_pixel(2, 1, image::Rgba([0, 0, 255, 128])); // bottom-right semi-blue

        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(rgba)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();

        let (dib, dibv5) = encode_png_to_dib_and_dibv5(&png).expect("valid DIB payloads");
        // 24-bit 3px row = 9 bytes -> padded to 12 bytes * 2 rows = 24 bytes + 40-byte header = 64
        assert_eq!(dib.len(), 64);
        assert_eq!(u32::from_le_bytes(dib[0..4].try_into().unwrap()), 40);
        // Bottom-up: top-left pixel (y=0) is stored in the SECOND row (offset 40 + 12 = 52) as BGR [0, 0, 255]
        assert_eq!(&dib[52..55], &[0, 0, 255]);
        // Transparent pixel at (1, 0) composites cleanly onto white [255, 255, 255]
        assert_eq!(&dib[55..58], &[255, 255, 255]);

        // 32-bit DIBV5: 124-byte header + 3*2*4 = 148 bytes
        assert_eq!(dibv5.len(), 148);
        assert_eq!(u32::from_le_bytes(dibv5[0..4].try_into().unwrap()), 124);
        // Transparent pixel at (1, 0) in row 1 (offset 124 + 12 + 4 = 140) preserves alpha = 0
        assert_eq!(dibv5[143], 0);
        // Bottom-right pixel (2, 1) is in first bottom-up row (offset 124 + 8 = 132) as BGRA [255, 0, 0, 128]
        assert_eq!(&dibv5[132..136], &[255, 0, 0, 128]);
    }

    #[test]
    fn encodes_hdrop_dropfiles_double_null_utf16() {
        let paths = vec!["C:\\A\\1.png".to_string(), "D:\\文档\\测试.pdf".to_string()];
        let raw = encode_hdrop_bytes(&paths).expect("non-empty HDROP");
        // Header: pFiles=20, fWide=1
        assert_eq!(u32::from_le_bytes(raw[0..4].try_into().unwrap()), 20);
        assert_eq!(i32::from_le_bytes(raw[16..20].try_into().unwrap()), 1);
        // Must end with double UTF-16 null (4 zero bytes)
        assert_eq!(&raw[raw.len() - 4..], &[0, 0, 0, 0]);
        assert!(encode_hdrop_bytes(&[]).is_none());
    }

    #[test]
    fn classifies_plain_text_file_manager_and_rich_targets() {
        assert_eq!(
            classify_target_input_kind(
                Some("WindowsTerminal"),
                Some("CASCADIA_HOSTING_WINDOW_CLASS"),
                None,
                None,
                None,
                None,
                false,
                true,
            ),
            TargetInputKind::PlainTextOnly
        );
        assert_eq!(
            classify_target_input_kind(
                Some("explorer"),
                Some("CabinetWClass"),
                Some("DirectUIHWND"),
                Some(50008),
                None,
                None,
                false,
                false,
            ),
            TargetInputKind::FileManager
        );
        assert_eq!(
            classify_target_input_kind(
                Some("explorer"),
                Some("CabinetWClass"),
                Some("Edit"),
                Some(50004),
                None,
                None,
                true,
                false,
            ),
            TargetInputKind::PlainTextOnly
        );
        assert_eq!(
            classify_target_input_kind(
                Some("chrome"),
                Some("Chrome_WidgetWin_1"),
                None,
                Some(50004),
                Some("OmniboxViewViews"),
                Some("combobox"),
                true,
                true,
            ),
            TargetInputKind::PlainTextOnly
        );
        // Multiline rich web/Electron chat box remains RichOrUnknown so images & files paste natively
        assert_eq!(
            classify_target_input_kind(
                Some("Antigravity"),
                Some("Chrome_WidgetWin_1"),
                None,
                Some(50004),
                None,
                Some("textbox"),
                true,
                true,
            ),
            TargetInputKind::RichOrUnknown
        );
    }

    #[test]
    fn filters_windows_ghost_and_invisible_system_snap_classes() {
        use super::is_ignored_windows_snap_class;

        assert!(is_ignored_windows_snap_class("Progman", 0, false));
        assert!(is_ignored_windows_snap_class("WorkerW", 0, false));
        assert!(is_ignored_windows_snap_class(
            "Windows.UI.Core.CoreWindow",
            0,
            true
        ));
        assert!(is_ignored_windows_snap_class(
            "EdgeUiInputTopWndClass",
            0,
            false
        ));
        assert!(is_ignored_windows_snap_class(
            "DummyDWMListenerWindow",
            0,
            false
        ));
        assert!(is_ignored_windows_snap_class(
            "ApplicationManager_ImmersiveShellWindow",
            0,
            false
        ));
        assert!(is_ignored_windows_snap_class("ForegroundStaging", 0, false));
        assert!(is_ignored_windows_snap_class("IME", 0, false));
        assert!(is_ignored_windows_snap_class("MSCTFIME UI", 0, false));
        // WS_EX_TRANSPARENT (0x20) click-through overlay must be ignored
        assert!(is_ignored_windows_snap_class(
            "Chrome_WidgetWin_1",
            0x0000_0020,
            true
        ));
        // Untitled WS_EX_TOOLWINDOW (0x80) helper window must be ignored
        assert!(is_ignored_windows_snap_class(
            "SomeElectronHelper",
            0x0000_0080,
            false
        ));

        // Real desktop apps and taskbar must be preserved
        assert!(!is_ignored_windows_snap_class(
            "Chrome_WidgetWin_1",
            0,
            true
        ));
        assert!(!is_ignored_windows_snap_class("CabinetWClass", 0, true));
        assert!(!is_ignored_windows_snap_class(
            "ApplicationFrameWindow",
            0,
            true
        ));
        assert!(!is_ignored_windows_snap_class(
            "Shell_TrayWnd",
            0x0000_0080,
            false
        ));
        assert!(!is_ignored_windows_snap_class(
            "FloatingToolbar",
            0x0000_0080,
            true
        ));
    }
}
