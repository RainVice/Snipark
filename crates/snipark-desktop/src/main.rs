#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;

use tracing_subscriber::EnvFilter;

use snipark_application::ClipboardService;
use snipark_platform::{
    SingleInstanceGuard, app_data_dir, configure_accessory_app, create_platform_bridge,
    start_clipboard_listener,
};
use snipark_storage::{
    MemorySecretStore, OsKeyringSecretStore, SecretStore, Storage, is_os_keyring_available,
};
use snipark_ui::{SniparkAppController, SniparkAssets};

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let data_dir = app_data_dir();
    let _instance_guard = match SingleInstanceGuard::acquire(&data_dir) {
        Ok(g) => g,
        Err(err) => {
            tracing::warn!("single instance check: {err}");
            return;
        }
    };

    let storage = match Storage::open(&data_dir) {
        Ok(s) => s,
        Err(err) => {
            // Strict D05 safety: never overwrite or silently delete an incompatible/corrupt DB!
            tracing::error!("refusing to open incompatible or corrupt database: {err}");
            return;
        }
    };

    let secrets: Arc<dyn SecretStore> = if is_os_keyring_available() {
        Arc::new(OsKeyringSecretStore)
    } else {
        Arc::new(MemorySecretStore::default())
    };

    let platform_bridge = create_platform_bridge();
    let service = match ClipboardService::new(storage, secrets, platform_bridge) {
        Ok(svc) => Arc::new(svc),
        Err(err) => {
            tracing::error!("failed to initialize ClipboardService: {err}");
            return;
        }
    };

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            tracing::error!("failed to build tokio runtime: {err}");
            return;
        }
    };
    let rt_handle = runtime.handle().clone();

    // Bounded channel prevents memory growth under clipboard bursts (04-architecture.md)
    let (tx, rx) = mpsc::sync_channel(128);
    let stop_flag = Arc::new(AtomicBool::new(false));
    let listener_handle = start_clipboard_listener(tx, stop_flag.clone());

    let open_on_start =
        !service.settings().onboarding_completed || std::env::args().any(|a| a == "--show");
    let service_for_run = service.clone();
    let stop_for_run = stop_flag.clone();

    // P07: `QuitMode::Explicit` prevents GPUI from auto-exiting on Windows/Linux when the
    // last floating popup closes (`gpui-0.3.0/src/app.rs:3584-3592`); only tray Quit exits.
    gpui_platform::application()
        .with_quit_mode(gpui::QuitMode::Explicit)
        .with_assets(SniparkAssets)
        .run(move |cx| {
            // P07: Hide Dock icon on macOS once NSApplication has initialized
            configure_accessory_app();

            SniparkAppController::bootstrap(
                service_for_run,
                rt_handle,
                data_dir,
                rx,
                stop_for_run,
                open_on_start,
                cx,
            );
        });

    // Clean orderly shutdown (07-product.md)
    stop_flag.store(true, Ordering::Relaxed);
    if let Some(handle) = listener_handle {
        let _ = handle.join();
    }
    service.shutdown_checkpoint();
    drop(runtime);
}
