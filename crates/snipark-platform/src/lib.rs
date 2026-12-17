pub mod hotkey;
pub mod icon;
pub mod single_instance;
pub mod tray;

#[cfg(target_os = "windows")]
mod windows_impl;

#[cfg(target_os = "macos")]
mod macos_impl;

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
mod linux_impl;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::SyncSender;

use raw_window_handle::RawWindowHandle;

use snipark_application::PlatformClipboardBridge;
use snipark_domain::ClipboardSnapshot;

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
) -> Option<std::thread::JoinHandle<()>> {
    #[cfg(target_os = "windows")]
    {
        Some(windows_impl::spawn_clipboard_listener(tx, stop_flag))
    }
    #[cfg(target_os = "macos")]
    {
        Some(macos_impl::spawn_clipboard_listener(tx, stop_flag))
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = (tx, stop_flag);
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

/// Configures OS-level window chrome for borderless floating overlay behavior:
/// - macOS: `CanJoinAllSpaces | FullScreenAuxiliary`, popup level, rounded layer, native `NSGlassEffectView` on macOS 26+
/// - Windows: `WS_EX_TOOLWINDOW | WS_EX_TOPMOST` + `DWMNCRP_DISABLED` so our transparent DirectComposition
///   Liquid Glass surface renders crisp anti-aliased corners and soft drop shadow with zero grey DWM frame
pub fn configure_floating_window(
    raw: RawWindowHandle,
    is_bubble: bool,
    glass: &snipark_domain::GlassSettings,
) {
    #[cfg(target_os = "windows")]
    {
        windows_impl::configure_floating_window(raw, is_bubble, glass);
    }
    #[cfg(target_os = "macos")]
    {
        macos_impl::configure_floating_window(raw, is_bubble, glass);
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = (raw, is_bubble, glass);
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
}

/// Configures menu-bar / tray-only accessory mode on macOS (hides Dock icon, P07).
pub fn configure_accessory_app() {
    #[cfg(target_os = "macos")]
    {
        macos_impl::configure_accessory_app();
    }
}

#[cfg(test)]
mod tests {
    use super::display_id_from_work_area;

    #[test]
    fn parses_windows_hmonitor_display_ids() {
        assert_eq!(display_id_from_work_area("hmonitor:65537"), Some(65537));
        assert_eq!(display_id_from_work_area("screen-0"), None);
        assert_eq!(display_id_from_work_area("hmonitor:invalid"), None);
    }
}
