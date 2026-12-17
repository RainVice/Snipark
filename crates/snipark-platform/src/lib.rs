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

/// Configures OS-level window chrome for borderless floating overlay behavior:
/// - macOS: `CanJoinAllSpaces | FullScreenAuxiliary`, popup level, no hide on deactivate (P09)
/// - Windows: `WS_EX_TOOLWINDOW | WS_EX_TOPMOST` (no taskbar button, stays above fullscreen)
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

/// Configures menu-bar / tray-only accessory mode on macOS (hides Dock icon, P07).
pub fn configure_accessory_app() {
    #[cfg(target_os = "macos")]
    {
        macos_impl::configure_accessory_app();
    }
}
