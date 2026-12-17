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

/// Configures OS-level window chrome for borderless floating overlay behavior:
/// - macOS: `CanJoinAllSpaces | FullScreenAuxiliary`, popup level, shadow, no hide on deactivate (P09)
/// - Windows: `WS_EX_TOOLWINDOW | WS_EX_TOPMOST` + Windows 11 native DWM rounded corners (`DWMWCP_ROUND`)
pub fn configure_floating_window(raw: RawWindowHandle, is_bubble: bool) {
    #[cfg(target_os = "windows")]
    {
        windows_impl::configure_floating_window(raw, is_bubble);
    }
    #[cfg(target_os = "macos")]
    {
        macos_impl::configure_floating_window(raw, is_bubble);
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = (raw, is_bubble);
    }
}

/// Applies exact virtual-screen physical positioning to a floating overlay window on Windows
/// (`SetWindowPos` with `SWP_NOACTIVATE`) so top/left taskbars and mixed-DPI monitors never
/// shift the window via Win32 `SetWindowPlacement` workspace-coordinate offsets.
/// On macOS/Linux GPUI positions accurately in logical coordinates directly.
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
