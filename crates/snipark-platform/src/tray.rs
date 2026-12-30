use std::sync::Arc;
#[cfg(any(target_os = "windows", target_os = "macos"))]
use std::sync::mpsc::{Receiver, sync_channel};

use snipark_domain::ResolvedLocale;
#[cfg(any(target_os = "windows", target_os = "macos"))]
use snipark_i18n::{TextKey, t};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayStatus {
    Recording,
    Paused,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    OpenPanel,
    StartScreenshot,
    StartRecording,
    PinClipboard,
    RestoreClickThroughPins,
    CloseAllPins,
    Pause5m,
    Pause15m,
    Pause60m,
    PauseManual,
    Resume,
    OpenSettings,
    Quit,
}

pub struct NativeTrayController {
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    tray: Option<tray_icon::TrayIcon>,
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    action_rx: Receiver<TrayAction>,
}

impl NativeTrayController {
    pub fn new_with_wake(
        locale: ResolvedLocale,
        status: TrayStatus,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        {
            use tray_icon::menu::MenuEvent;
            use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

            let (tx, rx) = sync_channel::<TrayAction>(64);
            let tx_click = tx.clone();
            let wake_click = wake.clone();
            TrayIconEvent::set_event_handler(Some(move |evt: TrayIconEvent| {
                if matches!(
                    evt,
                    TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    }
                ) && tx_click.try_send(TrayAction::OpenPanel).is_ok()
                {
                    wake_click();
                }
            }));
            MenuEvent::set_event_handler(Some(Arc::new(move |evt: MenuEvent| {
                let action = match evt.id().as_ref() {
                    "open" => Some(TrayAction::OpenPanel),
                    "screenshot" => Some(TrayAction::StartScreenshot),
                    "recording" => Some(TrayAction::StartRecording),
                    "pin_clipboard" => Some(TrayAction::PinClipboard),
                    "restore_pins" => Some(TrayAction::RestoreClickThroughPins),
                    "close_pins" => Some(TrayAction::CloseAllPins),
                    "pause_5" => Some(TrayAction::Pause5m),
                    "pause_15" => Some(TrayAction::Pause15m),
                    "pause_60" => Some(TrayAction::Pause60m),
                    "pause_manual" => Some(TrayAction::PauseManual),
                    "resume" => Some(TrayAction::Resume),
                    "settings" => Some(TrayAction::OpenSettings),
                    "quit" => Some(TrayAction::Quit),
                    _ => None,
                };
                if let Some(act) = action
                    && tx.try_send(act).is_ok()
                {
                    wake();
                }
            })));

            let (rgba, w, h) = crate::icon::tray_icon_rgba(status == TrayStatus::Paused);
            let icon = Icon::from_rgba(rgba, w, h).ok();
            let menu = build_tray_menu(locale, status);

            let mut builder = TrayIconBuilder::new()
                .with_tooltip(format!(
                    "{} — {}",
                    t(locale, TextKey::AppName),
                    status_label(locale, status)
                ))
                .with_menu(Box::new(menu))
                .with_menu_on_left_click(false);
            if let Some(ic) = icon {
                builder = builder.with_icon(ic);
            }
            let tray = builder.build().ok();
            Self {
                tray,
                action_rx: rx,
            }
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            let _ = (locale, status, wake);
            Self {}
        }
    }

    /// Rebuilds the tray menu and tooltip dynamically on runtime language or status switch (D10 / Q17).
    pub fn update(&mut self, locale: ResolvedLocale, status: TrayStatus) {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        if let Some(tray) = &self.tray {
            let menu = build_tray_menu(locale, status);
            tray.set_menu(Some(Box::new(menu)));
            let _ = tray.set_tooltip(Some(format!(
                "{} — {}",
                t(locale, TextKey::AppName),
                status_label(locale, status)
            )));
            let (rgba, w, h) = crate::icon::tray_icon_rgba(status == TrayStatus::Paused);
            if let Ok(icon) = tray_icon::Icon::from_rgba(rgba, w, h) {
                let _ = tray.set_icon(Some(icon));
            }
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            let _ = (locale, status);
        }
    }

    pub fn poll_actions(&self) -> Vec<TrayAction> {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        {
            let mut actions = Vec::new();
            while let Ok(act) = self.action_rx.try_recv() {
                actions.push(act);
            }
            actions
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            Vec::new()
        }
    }
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
fn status_label(locale: ResolvedLocale, status: TrayStatus) -> &'static str {
    match status {
        TrayStatus::Recording => t(locale, TextKey::TrayStatusRecording),
        TrayStatus::Paused => t(locale, TextKey::TrayStatusPaused),
        TrayStatus::Error => t(locale, TextKey::TrayStatusError),
    }
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
fn build_tray_menu(locale: ResolvedLocale, status: TrayStatus) -> tray_icon::menu::Menu {
    use tray_icon::menu::{Menu, MenuItem, PredefinedMenuItem};

    let menu = Menu::new();
    let status_item = MenuItem::with_id("status", status_label(locale, status), false, None);
    let open_item = MenuItem::with_id("open", t(locale, TextKey::TrayOpenPanel), true, None);
    let screenshot_item = MenuItem::with_id(
        "screenshot",
        t(locale, TextKey::TrayStartScreenshot),
        true,
        None,
    );
    let recording_item = MenuItem::with_id(
        "recording",
        t(locale, TextKey::TrayStartRecording),
        true,
        None,
    );
    let pin_item = MenuItem::with_id(
        "pin_clipboard",
        t(locale, TextKey::TrayPinClipboard),
        true,
        None,
    );
    let restore_pins = MenuItem::with_id(
        "restore_pins",
        t(locale, TextKey::TrayRestoreClickThrough),
        true,
        None,
    );
    let close_pins = MenuItem::with_id(
        "close_pins",
        t(locale, TextKey::TrayCloseAllPins),
        true,
        None,
    );
    let _ = menu.append(&status_item);
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&open_item);
    let _ = menu.append(&screenshot_item);
    let _ = menu.append(&recording_item);
    let _ = menu.append(&pin_item);
    let _ = menu.append(&restore_pins);
    let _ = menu.append(&close_pins);
    let _ = menu.append(&PredefinedMenuItem::separator());

    if status == TrayStatus::Paused {
        let resume = MenuItem::with_id("resume", t(locale, TextKey::TrayResume), true, None);
        let _ = menu.append(&resume);
    } else {
        let p5 = MenuItem::with_id("pause_5", t(locale, TextKey::TrayPause5m), true, None);
        let p15 = MenuItem::with_id("pause_15", t(locale, TextKey::TrayPause15m), true, None);
        let p60 = MenuItem::with_id("pause_60", t(locale, TextKey::TrayPause60m), true, None);
        let pm = MenuItem::with_id(
            "pause_manual",
            t(locale, TextKey::TrayPauseManual),
            true,
            None,
        );
        let _ = menu.append(&p5);
        let _ = menu.append(&p15);
        let _ = menu.append(&p60);
        let _ = menu.append(&pm);
    }

    let _ = menu.append(&PredefinedMenuItem::separator());
    let settings = MenuItem::with_id("settings", t(locale, TextKey::TraySettings), true, None);
    let quit = MenuItem::with_id("quit", t(locale, TextKey::TrayQuit), true, None);
    let _ = menu.append(&settings);
    let _ = menu.append(&quit);
    menu
}
